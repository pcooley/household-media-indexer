use crate::{
    catalog::Catalog,
    db::Inventory,
    fsops,
    model::{now, Metadata, Stored},
    progress::Progress,
    workflow::separate,
};
use anyhow::{ensure, Context, Result};
use clap::{Args, Subcommand};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read, Write},
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Args)]
pub struct Options {
    #[command(subcommand)]
    command: Action,
}

#[derive(Args, Clone, Debug, Deserialize, Serialize)]
#[group(required = true, multiple = false)]
struct Selection {
    /// Photos album identifier, as shown by the albums command
    #[arg(long)]
    album: Option<String>,
    /// Exact Photos item identifier, repeatable
    #[arg(long)]
    item: Vec<String>,
    /// The current selection in Photos
    #[arg(long)]
    selected: bool,
}

#[derive(Subcommand)]
enum Action {
    /// List Photos albums and their identifiers
    Albums {
        #[arg(long)]
        reader: PathBuf,
    },
    /// Inspect, hash, and preview a selection without publishing media
    Preview {
        #[arg(long)]
        reader: PathBuf,
        #[arg(long)]
        destination: PathBuf,
        /// Save a new preview file outside the Photos library and archive
        #[arg(long)]
        plan: PathBuf,
        #[command(flatten)]
        selection: Selection,
    },
    /// Archive the exact reviewed selection from a preview
    Import {
        #[arg(long)]
        reader: PathBuf,
        #[arg(long)]
        destination: PathBuf,
        #[arg(long)]
        plan: PathBuf,
    },
    /// Verify archive media, then copy and verify it on the backup
    Backup {
        #[arg(long)]
        batch: String,
        #[arg(long)]
        archive: PathBuf,
        #[arg(long)]
        destination: PathBuf,
    },
    /// Read the archived Photos items, resource paths, and metadata for a batch
    Show {
        #[arg(long)]
        batch: String,
    },
    /// Review exact eligible items for manual deletion in Photos
    Cleanup {
        #[arg(long)]
        batch: String,
        #[arg(long)]
        reader: PathBuf,
        #[arg(long)]
        archive: PathBuf,
        #[arg(long)]
        backup: PathBuf,
        /// Record approval for exactly the eligible items shown by this command
        #[arg(long)]
        approve: bool,
    },
    /// Reveal an exact item for review in Photos
    Reveal {
        #[arg(long)]
        reader: PathBuf,
        #[arg(long)]
        item: String,
    },
}

fn outside_photos_library(path: &Path) -> Result<()> {
    ensure!(
        !path.ancestors().any(|p| {
            p.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("photoslibrary"))
        }),
        "organizer files must be outside the Photos library"
    );
    Ok(())
}

impl Options {
    pub fn validate_paths(&self, state: &Path) -> Result<()> {
        outside_photos_library(state)?;
        let (roots, plan) = match &self.command {
            Action::Preview {
                destination, plan, ..
            }
            | Action::Import {
                destination, plan, ..
            } => (vec![destination], Some(plan)),
            Action::Backup {
                archive,
                destination,
                ..
            } => (vec![archive, destination], None),
            Action::Cleanup {
                archive, backup, ..
            } => (vec![archive, backup], None),
            _ => return Ok(()),
        };
        let plan = plan.map(|p| fsops::prospective(p)).transpose()?;
        if let Some(plan) = &plan {
            outside_photos_library(plan)?;
        }
        for path in roots {
            let root = fs::canonicalize(path)?;
            outside_photos_library(&root)?;
            separate(state, &root)?;
            if let Some(plan) = &plan {
                separate(plan, &root)?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Collection {
    id: String,
    title: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Resource {
    token: String,
    filename: String,
    role: String,
    orientation: Option<i32>,
}

impl Resource {
    fn original(&self) -> bool {
        matches!(
            self.role.as_str(),
            "original" | "alternate-original" | "paired-original"
        )
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Item {
    id: String,
    modified: Option<String>,
    date: Option<String>,
    location: Option<[f64; 2]>,
    caption: Option<String>,
    title: Option<String>,
    keywords: Vec<String>,
    albums: Vec<Collection>,
    resources: Vec<Resource>,
    issue: Option<String>,
    metadata_issue: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Media {
    hash: String,
    bytes: u64,
    path: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct PlannedItem {
    item: Item,
    media: Vec<Media>,
    incomplete: Option<String>,
    likely_matches: BTreeSet<String>,
    metadata_conflicts: Vec<String>,
}

#[derive(Deserialize, Serialize)]
struct Plan {
    version: u32,
    batch: String,
    archive_id: String,
    volume: String,
    items: Vec<PlannedItem>,
    bytes_to_copy: u64,
}

struct Reader(PathBuf);

impl Reader {
    fn new(path: PathBuf) -> Result<Self> {
        Ok(Self(
            fs::canonicalize(path).context("find the Photos reader executable")?,
        ))
    }

    fn command(&self, verb: &str) -> Command {
        let mut command = Command::new(&self.0);
        command.arg(verb);
        command
    }

    fn inspect(&self, selection: Selection) -> Result<Vec<Item>> {
        let mut cmd = self.command("inspect");
        if let Some(album) = selection.album {
            cmd.args(["album", &album]);
        } else if selection.selected {
            cmd.arg("selection");
        } else {
            cmd.arg("items").args(selection.item);
        }
        let out = cmd.output()?;
        ensure!(
            out.status.success(),
            "Photos reader: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let items: Vec<Item> =
            serde_json::from_slice(&out.stdout).context("invalid Photos inventory")?;
        let mut ids = BTreeSet::new();
        for item in &items {
            ensure!(
                !item.id.is_empty() && ids.insert(&item.id),
                "duplicate or empty Photos item ID"
            );
            let mut tokens = BTreeSet::new();
            for resource in &item.resources {
                ensure!(
                    tokens.insert(&resource.token),
                    "duplicate Photos resource token"
                );
            }
        }
        Ok(items)
    }

    fn read(&self, item: &Item, resource: &Resource, mut output: impl Write) -> Result<Media> {
        let mut child = self
            .command("read")
            .args([&item.id, &resource.token, &resource.filename])
            .arg(item.modified.as_deref().unwrap_or_default())
            .stdout(Stdio::piped())
            .spawn()?;
        let result: Result<Media> = (|| {
            let mut input = child
                .stdout
                .take()
                .context("missing Photos resource stream")?;
            let mut hash = Sha256::new();
            let mut bytes = 0u64;
            let mut buffer = vec![0u8; 1024 * 1024];
            let mut poll = libc::pollfd {
                fd: input.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            loop {
                crate::run::check()?;
                let ready = unsafe { libc::poll(&mut poll, 1, 100) };
                if ready == 0 {
                    continue;
                }
                if ready < 0 {
                    let error = io::Error::last_os_error();
                    if error.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(error.into());
                }
                let count = input.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                output.write_all(&buffer[..count])?;
                hash.update(&buffer[..count]);
                bytes = bytes
                    .checked_add(count as u64)
                    .context("resource size overflow")?;
            }
            Ok(Media {
                hash: format!("{:x}", hash.finalize()),
                bytes,
                path: None,
            })
        })();
        if result.is_err() {
            let _ = child.kill();
        }
        let status = child.wait()?;
        let media: Media = result?;
        ensure!(
            status.success() && media.bytes > 0,
            "Photos resource unavailable locally or unreadable: {}",
            resource.filename
        );
        Ok(media)
    }
}

fn read_only(path: &Path) -> Result<Connection> {
    ensure!(
        fs::symlink_metadata(path)?.file_type().is_file(),
        "expected a regular database"
    );
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    Ok(db)
}

fn has_table(db: &Connection, name: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
        [name],
        |r| r.get(0),
    )?)
}

pub fn has_originals(inv: &Inventory) -> Result<bool> {
    has_table(&inv.db, "photos_originals")
}

pub fn find_original(
    inv: &Inventory,
    cat: &Catalog,
    root: &Path,
    hash: &str,
) -> Result<Option<String>> {
    find_copy(&inv.db, Some(&cat.db), root, &inv.id, hash, true)
}

fn find_copy(
    inv: &Connection,
    catalog: Option<&Connection>,
    root: &Path,
    archive_id: &str,
    hash: &str,
    originals_only: bool,
) -> Result<Option<String>> {
    let Some(catalog) = catalog else {
        return Ok(None);
    };
    let mut query = inv.prepare(if originals_only {
        "SELECT f.path FROM photos_originals p JOIN files f ON f.path=p.path AND f.hash=p.hash
         WHERE p.hash=? AND NOT EXISTS(SELECT 1 FROM retired WHERE path=f.path) ORDER BY f.path"
    } else {
        "SELECT path FROM files WHERE hash=? AND NOT EXISTS(SELECT 1 FROM retired WHERE retired.path=files.path) ORDER BY path"
    })?;
    for path in query.query_map([hash], |r| r.get::<_, String>(0))? {
        crate::run::check()?;
        let path = path?;
        let eligible: bool = catalog.query_row(
                "SELECT EXISTS(SELECT 1 FROM copies c WHERE c.archive_id=? AND c.relative=? AND c.hash=?
                 AND c.kind='archive' AND c.status='verified' AND c.verified_at IS NOT NULL
                 AND NOT EXISTS(SELECT 1 FROM removals r WHERE r.copy_id=c.id
                     AND r.status IN ('pending','completed','needs-confirmation')))",
                params![archive_id, path, hash], |r| r.get(0))?;
        if !eligible {
            continue;
        }
        if fsops::safe(root, &path)
            .and_then(|p| fsops::hash(&p))
            .is_ok_and(|actual| actual == hash)
        {
            return Ok(Some(path));
        }
    }
    crate::run::check()?;
    Ok(None)
}

fn conflicts(db: Option<&Connection>, item: &Item, media: &[Media]) -> Result<Vec<String>> {
    let Some(db) = db else { return Ok(Vec::new()) };
    let mut conflicts = BTreeSet::new();
    for value in media {
        let row: Option<(Option<String>, Option<String>, Option<String>)> = db
            .query_row(
                "SELECT description,capture_date,tags FROM content c
             LEFT JOIN content_corrections cc ON c.hash=cc.hash WHERE c.hash=?",
                [&value.hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((description, date, tags)) = row else {
            continue;
        };
        if let (Some(a), Some(b)) = (description, &item.caption) {
            if a != *b {
                conflicts.insert(format!("{}: different catalog description", value.hash));
            }
        }
        if let (Some(a), Some(b)) = (date, &item.date) {
            if !b.starts_with(&a) {
                conflicts.insert(format!("{}: different catalog capture date", value.hash));
            }
        }
        if let Some(tags) = tags {
            let known: BTreeSet<String> = serde_json::from_str(&tags)?;
            if !item.keywords.is_empty() && known != item.keywords.iter().cloned().collect() {
                conflicts.insert(format!("{}: different catalog tags", value.hash));
            }
        }
    }
    Ok(conflicts.into_iter().collect())
}

fn version_binding(root: &Path, inventory: &Connection) -> Result<(String, String)> {
    let id = inventory.query_row("SELECT id FROM identity", [], |r| r.get(0))?;
    let volume: String =
        inventory.query_row("SELECT identity FROM volume_binding", [], |r| r.get(0))?;
    ensure!(
        fsops::identity(root)? == volume,
        "archive volume identity changed"
    );
    Ok((id, volume))
}

fn filename_candidates(
    inventory: &Connection,
    items: &[Item],
) -> Result<BTreeMap<String, Vec<(String, String)>>> {
    let mut candidates: BTreeMap<String, Vec<_>> = items
        .iter()
        .flat_map(|item| &item.resources)
        .filter(|resource| resource.original())
        .map(|resource| (resource.filename.to_lowercase(), Vec::new()))
        .collect();
    if candidates.is_empty() {
        return Ok(candidates);
    }
    let mut query = inventory.prepare("SELECT path,hash FROM files WHERE NOT EXISTS(SELECT 1 FROM retired WHERE retired.path=files.path) ORDER BY path")?;
    let mut records = query.query([])?;
    while let Some(row) = records.next()? {
        crate::run::check()?;
        let path: String = row.get(0)?;
        if let Some(name) = Path::new(&path).file_name().and_then(|name| name.to_str()) {
            if let Some(list) = candidates.get_mut(&name.to_lowercase()) {
                if list.len() < 21 {
                    list.push((path, row.get(1)?));
                }
            }
        }
    }
    Ok(candidates)
}

fn preview(
    state: &Path,
    reader: &Reader,
    root: &Path,
    path: &Path,
    selection: Selection,
) -> Result<()> {
    ensure!(!path.exists(), "preview file already exists");
    let inv = read_only(&fsops::safe(root, ".family-archive/inventory.sqlite")?)?;
    let (archive_id, volume) = version_binding(root, &inv)?;
    let catalog_path = state.join("catalog.sqlite");
    let catalog = catalog_path
        .exists()
        .then(|| read_only(&catalog_path))
        .transpose()?;
    let mut plan = Plan {
        version: 1,
        batch: uuid::Uuid::new_v4().to_string(),
        archive_id,
        volume,
        items: Vec::new(),
        bytes_to_copy: 0,
    };
    let items = reader.inspect(selection)?;
    let candidates = filename_candidates(&inv, &items)?;
    let mut new_hashes = BTreeSet::new();
    for item in items {
        crate::run::check()?;
        let mut planned = PlannedItem {
            incomplete: item.issue.clone(),
            item,
            media: Vec::new(),
            likely_matches: BTreeSet::new(),
            metadata_conflicts: Vec::new(),
        };
        if !planned.item.resources.iter().any(Resource::original) {
            planned
                .incomplete
                .get_or_insert_with(|| "no known original resources".into());
        }
        if planned.incomplete.is_none() {
            for resource in &planned.item.resources {
                match reader.read(&planned.item, resource, io::sink()) {
                    Ok(media) => planned.media.push(media),
                    Err(err) => {
                        crate::run::check()?;
                        planned.incomplete = Some(format!("{err:#}"));
                        break;
                    }
                }
            }
        }
        if planned.incomplete.is_none() {
            for (resource, media) in planned.item.resources.iter().zip(&mut planned.media) {
                if resource.original() {
                    media.path = find_copy(
                        &inv,
                        catalog.as_ref(),
                        root,
                        &plan.archive_id,
                        &media.hash,
                        false,
                    )?;
                    if let Some(matches) = candidates.get(&resource.filename.to_lowercase()) {
                        planned.likely_matches.extend(
                            matches
                                .iter()
                                .filter(|(_, hash)| hash != &media.hash)
                                .take(20)
                                .map(|(path, _)| path.clone()),
                        );
                    }
                }
                let key = if resource.original() {
                    media.hash.clone()
                } else {
                    proposed_path(&planned.item, resource, media)
                };
                if media.path.is_none() && new_hashes.insert(key) {
                    plan.bytes_to_copy = plan
                        .bytes_to_copy
                        .checked_add(media.bytes)
                        .context("preview size overflow")?;
                }
            }
            planned.metadata_conflicts =
                conflicts(catalog.as_ref(), &planned.item, &planned.media)?;
        }
        plan.items.push(planned);
    }
    ensure!(!plan.items.is_empty(), "no items in the Photos selection");
    let mut out = tempfile::NamedTempFile::new_in(path.parent().context("preview directory")?)?;
    serde_json::to_writer_pretty(out.as_file_mut(), &plan)?;
    out.as_file_mut().write_all(b"\n")?;
    out.as_file().sync_all()?;
    out.persist_noclobber(path)?;
    fsops::sync_dir(path.parent().unwrap())?;
    let complete = plan.items.iter().filter(|i| i.incomplete.is_none()).count();
    let reused = plan
        .items
        .iter()
        .flat_map(|i| &i.media)
        .filter(|m| m.path.is_some())
        .count();
    let review = plan
        .items
        .iter()
        .filter(|i| {
            i.item.metadata_issue.is_some()
                || !i.metadata_conflicts.is_empty()
                || !i.likely_matches.is_empty()
        })
        .count();
    println!("Photos preview {}. {complete} of {} complete, {reused} reusable resources, {} bytes to copy, {review} items flagged for review. {}",
        plan.batch, plan.items.len(), plan.bytes_to_copy, path.display());
    Ok(())
}

fn schema(cat: &Catalog) -> Result<()> {
    cat.db.execute_batch(
        "CREATE TABLE IF NOT EXISTS photos_batches(batch TEXT PRIMARY KEY,archive_id TEXT NOT NULL,volume TEXT NOT NULL,plan_hash TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS photos_items(batch TEXT NOT NULL REFERENCES photos_batches(batch),item_id TEXT NOT NULL,data TEXT NOT NULL,PRIMARY KEY(batch,item_id));
         CREATE TABLE IF NOT EXISTS photos_cleanup(batch TEXT NOT NULL,item_id TEXT NOT NULL,backup_id TEXT NOT NULL,approved_at TEXT NOT NULL,
             PRIMARY KEY(batch,item_id),FOREIGN KEY(batch,item_id) REFERENCES photos_items(batch,item_id));")?;
    Ok(())
}

fn proposed_path(item: &Item, resource: &Resource, expected: &Media) -> String {
    let date = item
        .date
        .as_deref()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.format("%Y/%m/%m-%d").to_string())
        .unwrap_or_else(|| "Needs Date Review".into());
    let original = Path::new(&resource.filename);
    let name = original
        .file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or("Photo");
    let name: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' => '-',
            c if c.is_control() => '-',
            c => c,
        })
        .take(35)
        .collect();
    let ext: String = original
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(12)
        .collect();
    let tag = if resource.original() {
        "original"
    } else if resource.role == "non-media" {
        "companion"
    } else {
        "edited"
    };
    format!(
        "{date}/Photos/{tag}-{}-{name}{}{ext}",
        expected.hash,
        if ext.is_empty() { "" } else { "." }
    )
}

struct SizedOutput<'a> {
    file: &'a mut fs::File,
    remaining: u64,
}
impl Write for SizedOutput<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > self.remaining {
            return Err(io::Error::other("resource exceeds reviewed byte count"));
        }
        let count = self.file.write(bytes)?;
        self.remaining -= count as u64;
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

fn publish_media(
    reader: &Reader,
    item: &Item,
    resource: &Resource,
    expected: &Media,
    root: &Path,
    rel: &str,
) -> Result<()> {
    let target = fsops::safe(root, rel)?;
    let _space = crate::capacity::reserve(
        root,
        expected.bytes,
        expected.bytes,
        crate::capacity::RESERVE,
    )?;
    let mut temp = tempfile::Builder::new()
        .prefix("photos-")
        .suffix(".partial")
        .tempfile_in(root.join(".family-archive"))?;
    let actual = reader.read(
        item,
        resource,
        SizedOutput {
            file: temp.as_file_mut(),
            remaining: expected.bytes,
        },
    )?;
    ensure!(
        actual.hash == expected.hash && actual.bytes == expected.bytes,
        "Photos resource changed since preview"
    );
    temp.as_file().sync_all()?;
    ensure!(
        fsops::hash(temp.path())? == expected.hash,
        "Photos archive readback mismatch"
    );
    fs::create_dir_all(target.parent().unwrap())?;
    fsops::publish(temp.path(), &target)?;
    fsops::sync_dir(target.parent().unwrap())?;
    Ok(())
}

fn record_content(cat: &Catalog, media: &Media, resource: &Resource) -> Result<()> {
    let metadata = Metadata {
        media: resource.role != "non-media",
        content_category: (resource.role == "non-media").then(|| "Other".into()),
        evidence: serde_json::json!({"Source": "macOS Photos"}),
        ..Default::default()
    };
    cat.db.execute(
        "INSERT OR IGNORE INTO content(hash,size,metadata,location_status) VALUES(?,?,?,'no-gps')",
        params![
            media.hash,
            i64::try_from(media.bytes)?,
            serde_json::to_string(&metadata)?
        ],
    )?;
    Ok(())
}

fn save_copy(
    cat: &Catalog,
    inv: &Inventory,
    root: &Path,
    batch: &str,
    media: &Media,
    kind: &str,
) -> Result<()> {
    let path = media
        .path
        .as_deref()
        .context("missing verified media path")?;
    let stamp = fsops::stamp(&fsops::safe(root, path)?)?;
    inv.put(&Stored {
        path: path.into(),
        hash: media.hash.clone(),
        size: media.bytes,
        batch: batch.into(),
        stamp: Some(stamp.clone()),
    })?;
    cat.copy(
        &media.hash,
        kind,
        root,
        path,
        &fsops::identity(root)?,
        Some(&inv.id),
        false,
        "verified",
        Some(&now()),
        Some(&stamp),
    )?;
    Ok(())
}

fn archive_item(
    reader: &Reader,
    cat: &Catalog,
    inv: &Inventory,
    root: &Path,
    batch: &str,
    planned: &mut PlannedItem,
) -> Result<()> {
    ensure!(
        planned.media.len() == planned.item.resources.len() && !planned.media.is_empty(),
        "Photos preview resource list is incomplete"
    );
    for (resource, media) in planned.item.resources.iter().zip(&mut planned.media) {
        crate::metadata::valid_hash(&media.hash)?;
        let reuse = resource
            .original()
            .then(|| find_copy(&inv.db, Some(&cat.db), root, &inv.id, &media.hash, false))
            .transpose()?
            .flatten();
        let path = if let Some(path) = reuse {
            path
        } else {
            // A deterministic name makes an interrupted copy discoverable. A
            // corrupt or retired path stays reserved and receives a new suffix.
            let first = proposed_path(&planned.item, resource, media);
            let mut chosen = None;
            for n in 0..10_000 {
                let candidate = if n == 0 {
                    first.clone()
                } else {
                    let p = Path::new(&first);
                    fsops::path_string(
                        &p.parent()
                            .unwrap()
                            .join(format!("{n}-{}", p.file_name().unwrap().to_string_lossy())),
                    )?
                };
                let reserved: bool = inv.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM retired WHERE path=?1
                        UNION ALL SELECT 1 FROM files WHERE path=?1 AND hash<>?2)",
                    params![candidate, media.hash],
                    |r| r.get(0),
                )?;
                if reserved || cat.removal_for_path(&inv.id, &candidate, &media.hash)? {
                    continue;
                }
                let target = fsops::safe(root, &candidate)?;
                if !target.exists() {
                    publish_media(reader, &planned.item, resource, media, root, &candidate)?;
                } else if fsops::hash(&target)? != media.hash {
                    continue;
                }
                chosen = Some(candidate);
                break;
            }
            chosen.context("could not allocate a Photos archive path")?
        };
        media.path = Some(path);
        record_content(cat, media, resource)?;
        save_copy(cat, inv, root, batch, media, "archive")?;
        if resource.original() {
            inv.db.execute(
                "INSERT OR IGNORE INTO photos_originals VALUES(?,?)",
                params![media.hash, media.path],
            )?;
        }
    }
    planned.metadata_conflicts = conflicts(Some(&cat.db), &planned.item, &planned.media)?;
    Ok(())
}

fn fetch_items(reader: &Reader, ids: Vec<String>) -> Result<BTreeMap<String, Item>> {
    // Limit argument size and keep failed or missing IDs explicit.
    let mut result = BTreeMap::new();
    for chunk in ids.chunks(100) {
        for item in reader.inspect(Selection {
            album: None,
            item: chunk.to_vec(),
            selected: false,
        })? {
            result.insert(item.id.clone(), item);
        }
    }
    Ok(result)
}

fn import(state: &Path, reader: &Reader, root: &Path, plan_path: &Path) -> Result<()> {
    let plan_bytes = fs::read(plan_path)?;
    let mut plan: Plan = serde_json::from_slice(&plan_bytes)?;
    ensure!(plan.version == 1, "unsupported Photos preview");
    uuid::Uuid::parse_str(&plan.batch).context("invalid Photos batch ID")?;
    let _lock = archive_lock(root)?;
    crate::storage::configure(None, Some(root))?;
    let inv = Inventory::open(root)?;
    ensure!(
        inv.id == plan.archive_id && fsops::identity(root)? == plan.volume,
        "preview is for another archive"
    );
    let cat = Catalog::open(state)?;
    schema(&cat)?;
    inv.db.execute_batch("CREATE TABLE IF NOT EXISTS photos_originals(hash TEXT NOT NULL,path TEXT NOT NULL,PRIMARY KEY(hash,path))")?;
    let plan_hash = format!("{:x}", Sha256::digest(&plan_bytes));
    cat.db.execute(
        "INSERT OR IGNORE INTO photos_batches VALUES(?,?,?,?)",
        params![plan.batch, plan.archive_id, plan.volume, plan_hash],
    )?;
    let prior: String = cat.db.query_row(
        "SELECT plan_hash FROM photos_batches WHERE batch=?",
        [&plan.batch],
        |r| r.get(0),
    )?;
    ensure!(
        prior == plan_hash,
        "a different preview already owns this batch ID"
    );
    let fresh = fetch_items(
        reader,
        plan.items
            .iter()
            .filter(|i| i.incomplete.is_none())
            .map(|i| i.item.id.clone())
            .collect(),
    )?;
    let mut failures = 0;
    for planned in &mut plan.items {
        crate::run::check()?;
        let id = planned.item.id.clone();
        if let Some(reason) = &planned.incomplete {
            eprintln!("Skipped Photos item {id}: {reason}");
            continue;
        }
        let attempt = (|| -> Result<()> {
            ensure!(
                fresh.get(&id) == Some(&planned.item),
                "item or metadata changed since preview"
            );
            // Rehash even reused resources so an old plan cannot bind new
            // source bytes to a prior archive location.
            for (resource, expected) in planned.item.resources.iter().zip(&planned.media) {
                let actual = reader.read(&planned.item, resource, io::sink())?;
                ensure!(
                    actual.hash == expected.hash && actual.bytes == expected.bytes,
                    "source bytes changed since preview"
                );
            }
            archive_item(reader, &cat, &inv, root, &plan.batch, planned)?;
            let tx = cat.db.unchecked_transaction()?;
            let data = serde_json::to_string(&planned)?;
            tx.execute(
                "DELETE FROM photos_cleanup WHERE batch=?1 AND item_id=?2
                 AND EXISTS(SELECT 1 FROM photos_items WHERE batch=?1 AND item_id=?2 AND data<>?3)",
                params![plan.batch, id, data],
            )?;
            tx.execute(
                "INSERT INTO photos_items VALUES(?,?,?) ON CONFLICT(batch,item_id) DO UPDATE SET data=excluded.data",
                params![plan.batch, id, data],
            )?;
            tx.commit()?;
            Ok(())
        })();
        if let Err(err) = attempt {
            crate::run::check()?;
            failures += 1;
            eprintln!("Photos item {id}: {err:#}");
        }
    }
    cat.snapshot(root)?;
    println!("Photos batch {}", plan.batch);
    ensure!(failures == 0, "{failures} Photos items failed; rerun import with the same preview to retry unchanged items");
    Ok(())
}

fn archive_lock(root: &Path) -> Result<fs::File> {
    let dir = fsops::safe(root, ".family-archive")?;
    ensure!(dir.is_dir(), "initialize this destination first");
    fsops::lock(&dir)
}

fn batch_items(
    cat: &Catalog,
    archive: &Path,
    inv: &Inventory,
    batch: &str,
) -> Result<Vec<PlannedItem>> {
    ensure!(
        has_table(&cat.db, "photos_batches")?,
        "no Photos imports in this catalog"
    );
    let (id, volume): (String, String) = cat
        .db
        .query_row(
            "SELECT archive_id,volume FROM photos_batches WHERE batch=?",
            [batch],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .context("unknown Photos batch")?;
    ensure!(
        id == inv.id && volume == fsops::identity(archive)?,
        "wrong Photos archive for this batch"
    );
    load_items(cat, batch)
}

fn load_items(cat: &Catalog, batch: &str) -> Result<Vec<PlannedItem>> {
    let mut q = cat
        .db
        .prepare("SELECT data FROM photos_items WHERE batch=? ORDER BY item_id")?;
    let items = q
        .query_map([batch], |r| r.get::<_, String>(0))?
        .map(|r| Ok(serde_json::from_str(&r?)?))
        .collect::<Result<Vec<_>>>()?;
    ensure!(!items.is_empty(), "no complete Photos items in this batch");
    Ok(items)
}

fn verify_copy(cat: &Catalog, inv: &Inventory, root: &Path, media: &Media) -> Result<()> {
    let path = media
        .path
        .as_deref()
        .context("missing recorded media path")?;
    let recorded: bool = inv.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM files WHERE path=?1 AND hash=?2 AND size=?3
            AND NOT EXISTS(SELECT 1 FROM retired WHERE path=?1))",
        params![path, media.hash, i64::try_from(media.bytes)?],
        |r| r.get(0),
    )?;
    ensure!(
        recorded && cat.evidence(&inv.id, path, &media.hash)?,
        "missing current verification record for {path}"
    );
    let target = fsops::safe(root, path)?;
    ensure!(
        fsops::hash(&target)? == media.hash,
        "checksum mismatch: {}",
        target.display()
    );
    Ok(())
}

fn backup(state: &Path, archive: &Path, root: &Path, batch: &str) -> Result<()> {
    separate(archive, root)?;
    let _archive_lock = archive_lock(archive)?;
    let _backup_lock = archive_lock(root)?;
    crate::storage::configure(Some(archive), Some(root))?;
    let source = Inventory::open(archive)?;
    let dest = Inventory::open(root)?;
    ensure!(source.id != dest.id, "archive and backup must be different");
    let cat = Catalog::open(state)?;
    let items = batch_items(&cat, archive, &source, batch)?;
    let meter = Progress::new("Photos backup", None);
    let mut done = BTreeSet::new();
    for media in items.iter().flat_map(|i| &i.media) {
        let path = media
            .path
            .as_deref()
            .context("missing archived media path")?;
        if done.insert(path) {
            crate::run::check()?;
            verify_copy(&cat, &source, archive, media)?;
            let retired: bool = dest.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM retired WHERE path=?)",
                [path],
                |r| r.get(0),
            )?;
            ensure!(
                !retired && !cat.removal_for_path(&dest.id, path, &media.hash)?,
                "backup path is retired"
            );
            fsops::copy_verified(
                &fsops::safe(archive, path)?,
                root,
                path,
                &media.hash,
                &meter,
            )?;
            save_copy(&cat, &dest, root, batch, media, "backup")?;
            meter.file(true);
        }
    }
    meter.finish();
    cat.snapshot(archive)?;
    cat.snapshot(root)?;
    println!("Verified Photos backup for {batch}");
    Ok(())
}

fn snapshot_has(db: &Connection, batch: &str, item: &PlannedItem) -> Result<bool> {
    if !has_table(db, "photos_items")? {
        return Ok(false);
    }
    let data = serde_json::to_string(item)?;
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM photos_items WHERE batch=? AND item_id=? AND data=?)",
        params![batch, item.item.id, data],
        |r| r.get(0),
    )?)
}

fn cleanup(
    state: &Path,
    reader: &Reader,
    archive: &Path,
    backup: &Path,
    batch: &str,
    approve: bool,
) -> Result<()> {
    separate(archive, backup)?;
    let _archive_lock = archive_lock(archive)?;
    let _backup_lock = archive_lock(backup)?;
    let a = Inventory::open(archive)?;
    let b = Inventory::open(backup)?;
    ensure!(a.id != b.id, "archive and backup must be different");
    let separate_volumes = fsops::identity(archive)? != fsops::identity(backup)?;
    if approve {
        ensure!(
            separate_volumes,
            "Photos cleanup approval requires archive and backup on separate volumes"
        );
    }
    let cat = Catalog::open(state)?;
    let recorded = batch_items(&cat, archive, &a, batch)?;
    let archive_snapshot = crate::snapshots::select(archive)?;
    let backup_snapshot = crate::snapshots::select(backup)?;
    let archive_metadata = read_only(archive_snapshot.as_ref())?;
    let backup_metadata = read_only(backup_snapshot.as_ref())?;
    let fresh = fetch_items(reader, recorded.iter().map(|i| i.item.id.clone()).collect())?;
    let mut eligible = Vec::new();
    for row in &recorded {
        crate::run::check()?;
        let item = &row.item;
        let attempt = (|| -> Result<()> {
            ensure!(
                fresh.get(&item.id) == Some(item),
                "asset unavailable or changed since import"
            );
            ensure!(
                item.metadata_issue.is_none(),
                "Photos metadata or exact item identification is incomplete"
            );
            let conflicts = conflicts(Some(&cat.db), item, &row.media)?;
            ensure!(conflicts.is_empty(), "{}", conflicts.join(", "));
            ensure!(
                snapshot_has(&archive_metadata, batch, row)?
                    && snapshot_has(&backup_metadata, batch, row)?,
                "archive or backup catalog snapshot lacks this exact item"
            );
            for (resource, media) in item.resources.iter().zip(&row.media) {
                let actual = reader.read(item, resource, io::sink())?;
                ensure!(
                    actual.hash == media.hash && actual.bytes == media.bytes,
                    "Photos resource changed since import"
                );
                verify_copy(&cat, &a, archive, media)?;
                verify_copy(&cat, &b, backup, media)?;
            }
            Ok(())
        })();
        match attempt {
            Ok(()) => eligible.push(item),
            Err(err) => eprintln!("Ineligible {}: {err:#}", item.id),
        }
    }
    crate::run::check()?;
    println!(
        "{}",
        serde_json::to_string_pretty(
            &eligible
                .iter()
                .map(|item| serde_json::json!({
                    "id": item.id, "title": item.title, "date": item.date, "albums": item.albums,
                    "files": item.resources.iter().map(|r| &r.filename).collect::<Vec<_>>(),
                }))
                .collect::<Vec<_>>()
        )?
    );
    if separate_volumes {
        println!("{} Photos items eligible for manual removal. Deleting from an iCloud Photos library also deletes synced items.", eligible.len());
    } else {
        println!("{} Photos items passed file and metadata checks. Cleanup approval requires archive and backup on separate volumes.", eligible.len());
    }
    if approve && !eligible.is_empty() {
        let token = format!("APPROVE {batch}");
        println!("Type {token} to record approval for these exact items.");
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        ensure!(answer.trim() == token, "approval not recorded");
        let current = fetch_items(reader, eligible.iter().map(|i| i.id.clone()).collect())?;
        ensure!(
            eligible.iter().all(|i| current.get(&i.id) == Some(*i)),
            "selection changed while awaiting approval"
        );
        let tx = cat.db.unchecked_transaction()?;
        for item in eligible {
            tx.execute(
                "INSERT OR REPLACE INTO photos_cleanup VALUES(?,?,?,?)",
                params![batch, item.id, b.id, now()],
            )?;
        }
        tx.commit()?;
        println!("Approval recorded. Use Photos to remove the approved items manually.");
    }
    Ok(())
}

pub fn execute(state: &Path, options: Options) -> Result<()> {
    match options.command {
        Action::Albums { reader } => {
            ensure!(
                Reader::new(reader)?.command("albums").status()?.success(),
                "Photos album listing failed"
            );
        }
        Action::Reveal { reader, item } => {
            ensure!(
                Reader::new(reader)?
                    .command("reveal")
                    .arg(item)
                    .status()?
                    .success(),
                "Photos item reveal failed"
            );
        }
        Action::Preview {
            reader,
            destination,
            plan,
            selection,
        } => preview(
            state,
            &Reader::new(reader)?,
            &fs::canonicalize(destination)?,
            &fsops::prospective(&plan)?,
            selection,
        )?,
        Action::Import {
            reader,
            destination,
            plan,
        } => import(
            state,
            &Reader::new(reader)?,
            &fs::canonicalize(destination)?,
            &plan,
        )?,
        Action::Backup {
            batch,
            archive,
            destination,
        } => backup(
            state,
            &fs::canonicalize(archive)?,
            &fs::canonicalize(destination)?,
            &batch,
        )?,
        Action::Show { batch } => {
            let cat = Catalog::open(state)?;
            ensure!(
                has_table(&cat.db, "photos_items")?,
                "no Photos imports in this catalog"
            );
            println!(
                "{}",
                serde_json::to_string_pretty(&load_items(&cat, &batch)?)?
            );
        }
        Action::Cleanup {
            batch,
            reader,
            archive,
            backup,
            approve,
        } => cleanup(
            state,
            &Reader::new(reader)?,
            &fs::canonicalize(archive)?,
            &fs::canonicalize(backup)?,
            &batch,
            approve,
        )?,
    }
    Ok(())
}
