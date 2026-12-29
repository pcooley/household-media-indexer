use crate::model::Metadata;
pub const INTERPRETATION_VERSION: u32 = 13;
const CACHE_BYTES: usize = 8 * 1024 * 1024;
const CACHE_ENTRIES: usize = 256;
use anyhow::{ensure, Context, Result};
use serde_json::{Map, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command,
};

pub fn label(s: &str) -> String {
    let s: String = s
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(80)
        .collect();
    if s.is_empty() {
        "Unknown-Device".into()
    } else {
        s
    }
}
const ARGS: &[&str] = &[
    "-j",
    "-G1",
    "-s",
    "-n",
    "-FileType",
    "-ContentIdentifier",
    "-MediaGroupUUID",
    "-ImageUniqueID",
    "-DocumentID",
    "-OriginalDocumentID",
    "-DerivedFrom",
    "-Description",
    "-Title",
    "-Subject",
    "-Keywords",
    "-MIMEType",
    "-ExifToolVersion",
    "-Error",
    "-Warning",
    "-DateTimeOriginal",
    "-SubSecTimeOriginal",
    "-CreateDate",
    "-DateCreated",
    "-OffsetTimeOriginal",
    "-CreationDate",
    "-ContentCreateDate",
    "-GPSDateStamp",
    "-GPSTimeStamp",
    "-GPSDateTime",
    "-Model",
    "-Make",
    "-SerialNumber",
    "-GPSLatitude",
    "-GPSLongitude",
    "-GPSLatitudeRef",
    "-GPSLongitudeRef",
    "-Canon:TimeZone",
    "-Nikon:TimeZone",
    "-Nikon:OffsetTime",
    "-QuickTime:TimeZone",
    "-Software",
    "-CreatorTool",
    "-ExifIFD:ModifyDate",
    "-IFD0:ModifyDate",
];
#[derive(Default)]
pub struct Reader {
    session: Option<crate::child::Session>,
    sequence: u64,
    cache: HashMap<String, Vec<u8>>,
    cache_bytes: usize,
    prefetched: HashMap<PathBuf, (String, Vec<u8>)>,
}
impl Reader {
    pub fn cached(&self, hash: Option<&str>) -> bool {
        hash.is_some_and(|h| self.cache.contains_key(h))
    }
    /// Prefetch a bounded multi-file response. Any uncertain mapping falls back
    /// to individual extraction; stamps prevent using pre-hash stale evidence.
    pub fn prefetch(&mut self, paths: &[PathBuf]) {
        self.prefetched.clear();
        let result = (|| -> Result<()> {
            let mut stamps = HashMap::new();
            let mut names = Vec::new();
            for path in paths.iter().take(20) {
                let path = std::fs::canonicalize(path)?;
                let name = path.to_str().context("non-UTF8 metadata path")?;
                if name.contains(['\n', '\r']) {
                    continue;
                }
                stamps.insert(path.clone(), crate::fsops::stamp(&path)?);
                names.push(name.to_owned());
            }
            if names.len() < 2 {
                return Ok(());
            }
            let (raw, success, _) = self.extract(&names)?;
            ensure!(success, "metadata batch reported failure");
            let rows: Vec<Value> = serde_json::from_slice(&raw)?;
            ensure!(rows.len() == names.len(), "incomplete metadata batch");
            let mut pending = HashMap::new();
            for row in rows {
                let path = PathBuf::from(
                    row["SourceFile"]
                        .as_str()
                        .context("batch missing source path")?,
                );
                let stamp = stamps
                    .remove(&path)
                    .context("unexpected or duplicate batch source")?;
                ensure!(
                    crate::fsops::stamp(&path)? == stamp,
                    "source changed during batch extraction"
                );
                let raw = serde_json::to_vec(&vec![row])?;
                pending.insert(path, (stamp, raw));
            }
            self.prefetched = pending;
            Ok(())
        })();
        if result.is_err() {
            self.prefetched.clear();
        }
    }
    fn ensure_session(&mut self) -> Result<()> {
        if self.session.is_none() {
            self.session = Some(
                crate::child::Session::spawn(Command::new("exiftool").args([
                    "-stay_open",
                    "True",
                    "-@",
                    "-",
                ]))
                .context("ExifTool is required; install with brew install exiftool")?,
            );
        }
        Ok(())
    }
    fn extract(&mut self, names: &[String]) -> Result<(Vec<u8>, bool, String)> {
        self.ensure_session()?;
        self.sequence += 1;
        let id = self.sequence;
        let ready = format!("{{ready{id}}}\n");
        let end = format!("archive-status-{id}:");
        let request = format!(
            "{}\n-echo4\n{end}${{status}}\n{}\n-execute{id}\n",
            ARGS.join("\n"),
            names.join("\n")
        );
        let result = self
            .session
            .as_mut()
            .unwrap()
            .request(request.as_bytes(), |out, err| {
                out.ends_with(ready.as_bytes()) && response_status(err, &end).is_some()
            });
        match result {
            Ok((mut out, err)) => {
                out.truncate(out.len() - ready.len());
                Ok((
                    out,
                    response_status(&err, &end) == Some(0),
                    String::from_utf8_lossy(&err).into_owned(),
                ))
            }
            Err(e) => {
                self.session.take();
                Err(e)
            }
        }
    }
    pub fn read(&mut self, path: &Path) -> Result<Metadata> {
        self.read_hashed(path, None)
    }
    pub fn read_hashed(&mut self, path: &Path, hash: Option<&str>) -> Result<Metadata> {
        let path = std::fs::canonicalize(path)?;
        let name = path.to_str().context("non-UTF8 metadata path")?;
        // Newlines cannot be represented in ExifTool's line-based argument protocol.
        if name.contains(['\n', '\r']) {
            return read_once(&path);
        }
        // Reuse only raw extraction, never path-dependent interpretations. The
        // caller supplies the digest it already computed under the I/O gate.
        if let Some(raw) = hash.and_then(|h| self.cache.get(h)) {
            return decode(&path, raw, true, "");
        }
        if let Some((stamp, raw)) = self.prefetched.remove(&path) {
            if crate::fsops::stamp(&path)? == stamp {
                let metadata = decode(&path, &raw, true, "")?;
                if metadata.extraction_error.is_none() {
                    if let Some(hash) = hash {
                        self.cache_raw(hash, &raw);
                    }
                }
                return Ok(metadata);
            }
        }
        self.ensure_session()?;
        match self.extract(&[name.to_owned()]) {
            Ok((out, success, stderr)) => {
                let metadata = decode(&path, &out, success, &stderr);
                if success
                    && metadata
                        .as_ref()
                        .is_ok_and(|m| m.extraction_error.is_none())
                {
                    if let Some(hash) = hash {
                        self.cache_raw(hash, &out);
                    }
                }
                metadata
            }
            Err(error) => {
                self.session.take(); // Restart on the next file; never reuse an uncertain response.
                let mut metadata = parse(&Map::new(), &path);
                metadata.extraction_error = Some(error.to_string());
                metadata
                    .warnings
                    .push(format!("Metadata extraction failed: {error}"));
                Ok(metadata)
            }
        }
    }
    fn cache_raw(&mut self, hash: &str, raw: &[u8]) {
        if raw.len() > CACHE_BYTES {
            return;
        }
        if self.cache.len() >= CACHE_ENTRIES || self.cache_bytes + raw.len() > CACHE_BYTES {
            self.cache.clear();
            self.cache_bytes = 0;
        }
        if let Some(old) = self.cache.insert(hash.into(), raw.to_vec()) {
            self.cache_bytes -= old.len();
        }
        self.cache_bytes += raw.len();
    }
}
// A pipe read may stop midway through the status marker. Wait for its newline
// so a partial status cannot finish a request or spill into the next response.
fn response_status(stderr: &[u8], marker: &str) -> Option<u32> {
    stderr.split_inclusive(|b| *b == b'\n').find_map(|line| {
        let line = line.strip_suffix(b"\n")?;
        std::str::from_utf8(line)
            .ok()?
            .trim_end_matches('\r')
            .strip_prefix(marker)?
            .parse()
            .ok()
    })
}
pub fn read(path: &Path) -> Result<Metadata> {
    Reader::default().read(path)
}
fn read_once(path: &Path) -> Result<Metadata> {
    let (success, stdout, stderr) =
        crate::child::Session::output(Command::new("exiftool").args(ARGS).arg(path))
            .context("ExifTool one-shot metadata read failed")?;
    decode(path, &stdout, success, &String::from_utf8_lossy(&stderr))
}
fn decode(path: &Path, stdout: &[u8], success: bool, stderr: &str) -> Result<Metadata> {
    let mut obj = serde_json::from_slice::<Vec<Value>>(stdout)
        .ok()
        .and_then(|v| v.first().and_then(Value::as_object).cloned())
        .unwrap_or_default();
    if obj.contains_key("SourceFile") {
        obj.insert(
            "SourceFile".into(),
            Value::String(path.to_string_lossy().into_owned()),
        );
    }
    let reported_error = obj
        .iter()
        .find(|(k, _)| k.ends_with(":Error"))
        .and_then(|(_, v)| v.as_str())
        .map(str::to_owned);
    let unknown = reported_error.as_deref() == Some("Unknown file type");
    let error = if unknown {
        None
    } else if let Some(error) = reported_error {
        Some(error)
    } else if !success || obj.is_empty() {
        Some(format!(
            "ExifTool could not extract metadata ({}): {}",
            if success {
                "empty response"
            } else {
                "nonzero status"
            },
            stderr.chars().take(4096).collect::<String>()
        ))
    } else {
        None
    };
    if let Some(error) = &error {
        obj.insert(
            "Archive:MetadataExtractionError".into(),
            Value::String(error.clone()),
        );
    }
    let mut metadata = parse(&obj, path);
    if let Some(error) = error {
        metadata.capture_time = None;
        metadata.date_folder = None;
        metadata.latitude = None;
        metadata.longitude = None;
        metadata.extraction_error = Some(error.clone());
        metadata.warnings.push(format!("Metadata extraction failed; readable bytes remain eligible for verified preservation. Format validity is unknown: {error}"));
    }
    for (key, value) in &obj {
        if key.ends_with(":Warning") {
            metadata.warnings.push(format!("ExifTool warning: {value}"));
        }
    }
    Ok(metadata)
}

pub fn parse(obj: &Map<String, Value>, path: &Path) -> Metadata {
    let text = |tag: &str| {
        obj.iter()
            .filter(|(k, _)| {
                if tag.contains(':') {
                    k.as_str() == tag
                } else {
                    k.ends_with(&format!(":{tag}"))
                }
            })
            .filter_map(|(_, v)| {
                v.as_str()
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
            })
            .collect::<Vec<_>>()
    };
    let mime = text("MIMEType").into_iter().next().unwrap_or_default();
    let ext = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let media = mime.starts_with("image/")
        || mime.starts_with("video/")
        || matches!(
            ext.as_str(),
            "jpg"
                | "jpeg"
                | "png"
                | "bmp"
                | "mxf"
                | "heic"
                | "heif"
                | "tif"
                | "tiff"
                | "gif"
                | "webp"
                | "raw"
                | "cr2"
                | "cr3"
                | "nef"
                | "orf"
                | "rw2"
                | "raf"
                | "arw"
                | "dng"
                | "mp4"
                | "mov"
                | "m4v"
                | "avi"
                | "mpg"
                | "mpeg"
                | "mts"
                | "m2ts"
                | "mkv"
                | "wmv"
        );
    let mut m = Metadata {
        interpretation_version: INTERPRETATION_VERSION,
        media,
        device: text("Model").first().cloned(),
        evidence: Value::Object(obj.clone()),
        ..Default::default()
    };
    if let Some(evidence) = m.evidence.as_object_mut() {
        evidence.insert(
            "FamilyArchive:InterpretationVersion".into(),
            Value::from(INTERPRETATION_VERSION),
        );
    }
    if m.device.is_none() {
        if let Some(make) = text("Make").first() {
            m.device = Some(make.clone());
        }
        if m.device.is_none() {
            for software in text("Software").into_iter().chain(text("CreatorTool")) {
                let lower = software.to_lowercase();
                let family = if lower.contains("iphone") {
                    Some("iPhone")
                } else if lower.contains("ipad") {
                    Some("iPad")
                } else if lower.contains("android") {
                    Some("Android")
                } else {
                    None
                };
                if let Some(family) = family {
                    m.device = Some(family.into());
                    m.warnings.push(format!("Device family inferred from software/creator tool: {software}; capture hardware unverified"));
                    break;
                }
            }
        }
    }
    let synthetic = media
        && obj
            .get("CBOR:Title")
            .and_then(Value::as_str)
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("Generated Image"));
    if synthetic {
        m.content_category = Some("Synthetic".into());
        m.device = None;
        m.warnings.push("Synthetic/generated image indicated by CBOR:Title; capture date and device require review".into());
    }
    if let Some(evidence) = m.evidence.as_object_mut() {
        let device_basis = if synthetic {
            "not-applicable"
        } else if !text("Model").is_empty() || !text("Make").is_empty() {
            "recorded-make-model"
        } else if m.device.is_some() {
            "software-family-hint"
        } else {
            "unknown"
        };
        evidence.insert(
            "FamilyArchive:DeviceEvidence".into(),
            serde_json::json!({"basis":device_basis,"ownership_inferred":false}),
        );
        evidence.insert("FamilyArchive:SyntheticEvidence".into(),serde_json::json!({"basis":if synthetic {"explicit-cbor-marker"} else {"not-established"}}));
    }
    let number = |tag: &str| {
        obj.iter()
            .find(|(k, _)| k.ends_with(&format!(":{tag}")))
            .and_then(|(_, v)| v.as_f64().or_else(|| v.as_str()?.parse().ok()))
    };
    if let (Some(mut lat), Some(mut lon)) = (number("GPSLatitude"), number("GPSLongitude")) {
        if text("GPSLatitudeRef").first().is_some_and(|s| s == "S") {
            lat = -lat.abs();
        }
        if text("GPSLongitudeRef").first().is_some_and(|s| s == "W") {
            lon = -lon.abs();
        }
        if lat.is_finite()
            && lon.is_finite()
            && (-90.0..=90.0).contains(&lat)
            && (-180.0..=180.0).contains(&lon)
        {
            m.latitude = Some(lat);
            m.longitude = Some(lon);
        } else {
            m.warnings.push("Invalid GPS coordinates".into());
        }
    }
    // Raw capture interpretation precedes the source-specific ranked planning pass.
    let video = mime.starts_with("video/")
        || matches!(
            ext.as_str(),
            "mov" | "mp4" | "m4v" | "avi" | "mts" | "m2ts" | "mkv" | "wmv" | "mxf"
        );
    let mut candidates: Vec<(u8, String, String)> = obj
        .iter()
        .filter_map(|(key, value)| {
            let value = value.as_str()?;
            // MXF package creation is retained as evidence but is not necessarily
            // capture time. No promotion without a capture-specific field.
            if key.starts_with("FilePackage:") {
                return None;
            }
            let rank = if video {
                if key.ends_with(":CreationDate")
                    || key.contains(":CreationDate-")
                    || key.ends_with(":ContentCreateDate")
                    || key.ends_with(":DateTimeOriginal")
                {
                    0
                } else if key.ends_with(":CreateDate") {
                    1
                } else {
                    return None;
                }
            } else if key.ends_with(":DateTimeOriginal") {
                if key.starts_with("XMP") {
                    1
                } else {
                    0
                }
            } else if (key.starts_with("ExifIFD:") || key.starts_with("XMP"))
                && (key.ends_with(":CreateDate") || key.ends_with(":DateCreated"))
            {
                2
            } else {
                return None;
            };
            Some((rank, key.clone(), value.into()))
        })
        .collect();
    // Reject invalid candidates independently; field priority then earliest date
    // resolves conflicts without allowing a malformed field to hide valid evidence.
    candidates.retain(|(_, _, s)| {
        s.get(..19)
            .is_some_and(|v| chrono::NaiveDateTime::parse_from_str(v, "%Y:%m:%d %H:%M:%S").is_ok())
    });
    candidates.sort_by(|a, b| (a.0, &a.2, &a.1).cmp(&(b.0, &b.2, &b.1)));
    let different_days = candidates
        .iter()
        .filter_map(|(_, _, s)| s.get(..10))
        .collect::<std::collections::BTreeSet<_>>()
        .len()
        > 1;
    if different_days {
        m.warnings.push("Capture candidates disagree; field priority then earliest date selected; alternatives retained".into());
    }
    if video {
        let anchors: Vec<_> = candidates
            .iter()
            .filter_map(|(_, key, s)| {
                chrono::DateTime::parse_from_str(s, "%Y:%m:%d %H:%M:%S%.f%:z")
                    .ok()
                    .map(|d| (key, d))
            })
            .collect();
        let container = obj
            .get("QuickTime:CreateDate")
            .and_then(Value::as_str)
            .and_then(|s| chrono::NaiveDateTime::parse_from_str(s, "%Y:%m:%d %H:%M:%S").ok());
        if let Some(container) = container {
            if !anchors.is_empty()
                && anchors.iter().all(|(_, d)| {
                    (d.with_timezone(&chrono::Utc) - container.and_utc())
                        .num_milliseconds()
                        .abs()
                        <= 1000
                        && d.date_naive() == anchors[0].1.date_naive()
                })
            {
                m.evidence["FamilyArchive:TimezoneReconciliation"] = serde_json::json!({"status":"same-instant", "container_utc":container.and_utc().to_rfc3339(),"local_date":anchors[0].1.date_naive().to_string()});
            }
        }
    }
    let gps_composite = obj.get("Composite:GPSDateTime").and_then(Value::as_str);
    let gps_days = text("GPSDateStamp");
    let gps_times = text("GPSTimeStamp");
    let component = gps_days
        .first()
        .zip(gps_times.first())
        .map(|(d, t)| format!("{d} {t}Z"));
    let parse_gps = |s: &str| {
        chrono::DateTime::parse_from_str(s, "%Y:%m:%d %H:%M:%S%.f%#z")
            .ok()
            .filter(|d| d.offset().local_minus_utc() == 0 && d.timestamp() >= 0)
    };
    let composite = gps_composite.and_then(parse_gps);
    let parts = component.as_deref().and_then(parse_gps);
    let consistent = gps_days.len() <= 1
        && gps_times.len() <= 1
        && !(gps_composite.is_some() && composite.is_none())
        && !(component.is_some() && parts.is_none())
        && composite
            .zip(parts)
            .is_none_or(|(a, b)| (a - b).num_milliseconds().abs() <= 1000);
    if consistent {
        if let Some(time) = composite.or(parts) {
            m.evidence["FamilyArchive:GPSUtcEvidence"] =
                serde_json::json!({"utc":time.to_rfc3339(),"local_day":"unresolved"});
        }
    } else {
        m.evidence["FamilyArchive:GPSUtcEvidence"] =
            serde_json::json!({"status":"invalid-or-conflicting","local_day":"unresolved"});
    }
    if let Some(obj) = m.evidence.as_object_mut() {
        obj.insert(
            "FamilyArchive:InterpretationVersion".into(),
            Value::from(INTERPRETATION_VERSION),
        );
    }
    let mut offsets = text("OffsetTimeOriginal");
    offsets.sort();
    offsets.dedup();
    let had_offset_time_original = !offsets.is_empty();

    // v011: fallback to maker-note timezone tags for video files when OffsetTimeOriginal is missing
    let maker_note_tz = if had_offset_time_original {
        Vec::new()
    } else {
        let mut all_tz = Vec::new();
        for tag in [
            "Canon:TimeZone",
            "Nikon:TimeZone",
            "QuickTime:TimeZone",
            "Nikon:OffsetTime",
        ] {
            if let Some(value) = obj.get(tag) {
                if let Some(text) = value.as_str() {
                    all_tz.push(text.to_owned());
                } else if let Some(minutes) = value
                    .as_i64()
                    .filter(|_| matches!(tag, "Canon:TimeZone" | "Nikon:TimeZone"))
                {
                    if (-840..=840).contains(&minutes) {
                        all_tz.push(format!(
                            "{}{:02}:{:02}",
                            if minutes < 0 { "-" } else { "+" },
                            minutes.abs() / 60,
                            minutes.abs() % 60
                        ));
                    } else {
                        all_tz.push("invalid offset".into());
                    }
                }
            }
        }
        all_tz.sort();
        all_tz.dedup();
        all_tz
    };
    let mut effective_offsets = if had_offset_time_original {
        offsets
    } else {
        maker_note_tz
    };
    effective_offsets.sort_by_key(|s| {
        chrono::DateTime::parse_from_str(&format!("2000:01:01 00:00:00{s}"), "%Y:%m:%d %H:%M:%S%:z")
            .map(|d| d.offset().local_minus_utc())
            .unwrap_or(i32::MAX)
    });
    if effective_offsets.len() > 1 {
        m.warnings
            .push("Conflicting recorded offsets; deterministic earliest offset selected".into());
        effective_offsets.truncate(1);
    }
    let dates: Vec<String> = candidates
        .iter()
        .filter(|(_, _, value)| {
            let suffix = value.get(19..).unwrap_or("");
            let inline = if suffix.ends_with('Z') {
                Some("+00:00")
            } else {
                suffix.rfind(['+', '-']).map(|i| &suffix[i..])
            };
            let valid = |s: &str| {
                chrono::DateTime::parse_from_str(
                    &format!("2000:01:01 00:00:00{s}"),
                    "%Y:%m:%d %H:%M:%S%:z",
                )
                .is_ok()
            };
            !inline.is_some_and(|s| !valid(s))
                && !(video && inline.is_none() && effective_offsets.is_empty())
                && !(inline == Some("+00:00") && effective_offsets.is_empty())
        })
        .take(1)
        .map(|(_, _, s)| s.clone())
        .collect();
    if dates.len() == 1 {
        let value = &dates[0];
        m.capture_time = Some(value.clone());
        let suffix = value.get(19..).unwrap_or("");
        let inline = if suffix.ends_with('Z') {
            Some("+00:00")
        } else {
            suffix.rfind(['+', '-']).map(|i| &suffix[i..])
        };
        let offset = effective_offsets.first().map(String::as_str);
        let valid_offset = |s: &str| {
            chrono::DateTime::parse_from_str(
                &format!("2000:01:01 00:00:00{s}"),
                "%Y:%m:%d %H:%M:%S%:z",
            )
            .is_ok()
        };
        let utc_with_zone = video && inline == Some("+00:00") && offset.is_some_and(valid_offset);
        if !utc_with_zone && inline.zip(offset).is_some_and(|(a, b)| a != b) {
            m.warnings.push(
                "Inline capture offset takes priority over conflicting auxiliary offset".into(),
            );
        }
        let conflict = inline.is_some_and(|s| !valid_offset(s))
            || (inline.is_none() && offset.is_some_and(|s| !valid_offset(s)));
        // A UTC-only timestamp has no evidence for the capture zone.
        let utc_only = inline == Some("+00:00") && offset.is_none();

        // v011: warn if we used maker-note timezone fallback
        let used_maker_note = !had_offset_time_original && !effective_offsets.is_empty();
        if used_maker_note {
            m.warnings
                .push("Capture date/time zone inferred from maker-note tag".into());
        }

        let missing_video_zone = video && inline.is_none() && offset.is_none();
        if !conflict && !utc_only && !missing_video_zone {
            if let Some(local) = value.get(..19) {
                if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(local, "%Y:%m:%d %H:%M:%S") {
                    let local = if utc_with_zone {
                        let zone = chrono::DateTime::parse_from_str(
                            &format!("2000:01:01 00:00:00{}", offset.unwrap()),
                            "%Y:%m:%d %H:%M:%S%:z",
                        )
                        .unwrap();
                        dt.and_utc().with_timezone(zone.offset()).naive_local()
                    } else {
                        dt
                    };
                    m.date_folder = Some(local.format("%Y/%m/%m-%d").to_string());
                    if inline.is_none() && offset.is_none() {
                        m.warnings
                            .push("Capture date used as written; time zone missing".into());
                    }
                }
            }
        }
    }

    if synthetic {
        m.capture_time = None;
        m.date_folder = None;
    }
    // Source-specific folder selection happens in ranked planning, after extraction.
    let suggestions = path_dates(path);
    if !suggestions.is_empty() {
        if let Some(evidence) = m.evidence.as_object_mut() {
            evidence.insert(
                "FamilyArchive:PathDateSuggestions".into(),
                serde_json::json!(suggestions),
            );
        }
        if m.date_folder.is_none() {
            m.warnings.push("Folder date available for ranked planning; capture date/timezone remains unresolved".into());
        }
    }
    if m.date_folder.is_none() {
        m.warnings
            .push("Missing, invalid, conflicting, or UTC-only capture date; needs review".into());
    }
    if let Some(evidence) = m.evidence.as_object_mut() {
        evidence.insert("FamilyArchive:CaptureDecision".into(),serde_json::json!({
            "status": if m.date_folder.is_some() { "recorded-capture-date" } else { "needs-review" },
            "selected_field": candidates.iter().find(|(_,_,v)|dates.first()==Some(v)).map(|(_,key,_)|key),
            "zone_evidence": effective_offsets,
            "path_dates_pending_ranked_planning": true
        }));
    }
    m
}
fn path_dates(path: &Path) -> Vec<String> {
    let mut dates = std::collections::BTreeSet::new();
    let text = path.to_string_lossy();
    let bytes = text.as_bytes();
    for (i, w) in bytes.windows(10).enumerate() {
        if w[4] != b'-' || w[7] != b'-' {
            continue;
        }
        if i > 0 && bytes[i - 1].is_ascii_digit() {
            continue;
        }
        if bytes.get(i + 10).is_some_and(u8::is_ascii_digit) {
            continue;
        }
        if let Ok(value) = std::str::from_utf8(w) {
            if let Ok(date) = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d") {
                dates.insert(date.format("%Y-%m-%d").to_string());
            }
        }
    }
    dates.into_iter().collect()
}
pub fn destination(m: &Metadata, relative: &Path) -> Result<PathBuf> {
    if !m.media {
        return Ok(Path::new("Other Files").join(relative));
    }
    let device = label(m.device.as_deref().unwrap_or("Unknown-Device"));
    Ok(
        Path::new(m.date_folder.as_deref().unwrap_or("Needs Date Review"))
            .join(device)
            .join(relative.file_name().context("missing filename")?),
    )
}
pub fn valid_hash(s: &str) -> Result<()> {
    ensure!(
        s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()),
        "expected SHA-256"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn weak_clues_remain_explicit_evidence_without_capture_claims() {
        let v =
            serde_json::json!({"IFD0:Software":"Picasa","IFD0:ModifyDate":"2014:01:01 00:00:00"});
        let m = parse(v.as_object().unwrap(), Path::new("/2014-01-01/scan.bmp"));
        assert!(m.media && m.device.is_none() && m.date_folder.is_none());
        assert_eq!(
            m.evidence["FamilyArchive:DeviceEvidence"]["basis"],
            "unknown"
        );
        assert_eq!(
            m.evidence["FamilyArchive:CaptureDecision"]["status"],
            "needs-review"
        );
        let v = serde_json::json!({"FilePackage:CreationDate":"2014:01:01 00:00:00-08:00"});
        let m = parse(v.as_object().unwrap(), Path::new("clip.mxf"));
        assert!(m.media && m.date_folder.is_none());
    }
    #[test]
    fn batch_metadata_matches_single_and_rejects_changed_source() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<_> = (0..25)
            .map(|i| {
                let p = dir.path().join(format!("{i}.txt"));
                std::fs::write(&p, format!("fixture {i}\n")).unwrap();
                p
            })
            .collect();
        let mut reader = Reader::default();
        reader.prefetch(&paths);
        assert_eq!(reader.prefetched.len(), 20);
        for p in paths.iter().take(19) {
            let got = reader.read(p).unwrap();
            let expected = read_once(&std::fs::canonicalize(p).unwrap()).unwrap();
            assert_eq!(got.evidence, expected.evidence);
        }
        std::fs::write(&paths[19], "%PDF-1.4\n").unwrap();
        let got = reader.read(&paths[19]).unwrap();
        let expected = read_once(&std::fs::canonicalize(&paths[19]).unwrap()).unwrap();
        assert_eq!(got.extraction_error, expected.extraction_error);
        assert_eq!(got.evidence, expected.evidence);
        // A missing source causes batch fallback, preserving individual diagnostics.
        std::fs::remove_file(&paths[20]).unwrap();
        reader.prefetch(&paths[18..21]);
        assert!(reader.prefetched.is_empty());
    }
    #[test]
    fn helper_status_requires_complete_matching_line() {
        let marker = "archive-status-12:";
        for partial in [
            "archive-status-12:",
            "archive-status-12:0",
            "archive-status-1:0\n",
            "archive-status-12:bad\n",
        ] {
            assert_eq!(response_status(partial.as_bytes(), marker), None);
        }
        assert_eq!(
            response_status(b"warning\narchive-status-12:0\n", marker),
            Some(0)
        );
        assert_eq!(response_status(b"archive-status-12:1\r\n", marker), Some(1));
        assert_eq!(
            response_status(b"\xff\narchive-status-12:0\n", marker),
            Some(0)
        );
    }
    fn metadata(v: Value) -> Metadata {
        parse(v.as_object().unwrap(), Path::new("image.jpg"))
    }
    #[test]
    fn container_create_date_requires_recorded_zone() {
        let mut value = serde_json::json!({"File:MIMEType":"video/quicktime","QuickTime:CreateDate":"2014:01:26 03:00:00"});
        assert!(parse(value.as_object().unwrap(), Path::new("clip.mov"))
            .date_folder
            .is_none());
        value["Canon:TimeZone"] = serde_json::json!("-08:00");
        assert_eq!(
            parse(value.as_object().unwrap(), Path::new("clip.mov"))
                .date_folder
                .as_deref(),
            Some("2014/01/01-26")
        );
    }
    #[test]
    fn path_dates_are_valid_unicode_safe_suggestions_only() {
        let path = Path::new("/family-archive/é旅-2004-02-30/2004-07-15/image.jpg");
        let m = parse(&Map::new(), path);
        assert!(m.date_folder.is_none());
        assert_eq!(
            m.evidence["FamilyArchive:PathDateSuggestions"],
            serde_json::json!(["2004-07-15"])
        );
        assert!(path_dates(Path::new("/12345-01-01/2024-13-31/file")).is_empty());
        assert_eq!(
            path_dates(Path::new("/2024-02-29/a/2024-03-01/f")),
            vec!["2024-02-29", "2024-03-01"]
        );
    }
    #[test]
    fn path_cannot_override_capture_or_resolve_conflicts() {
        let path = Path::new("/1999-01-01/image.jpg");
        let good = serde_json::json!({"ExifIFD:DateTimeOriginal":"2004:07:15 00:30:00"});
        assert_eq!(
            parse(good.as_object().unwrap(), path)
                .date_folder
                .as_deref(),
            Some("2004/07/07-15")
        );
        let conflict = serde_json::json!({"ExifIFD:DateTimeOriginal":"2004:07:15 00:30:00","XMP-exif:DateTimeOriginal":"2004:07:16 00:30:00"});
        // Embedded field priority wins, with conflicts retained as warnings.
        assert_eq!(
            parse(conflict.as_object().unwrap(), path)
                .date_folder
                .as_deref(),
            Some("2004/07/07-15")
        );
    }
    #[test]
    fn maker_note_offsets_handle_midnight_and_conflicts() {
        for zone in [serde_json::json!("-08:00"), serde_json::json!(-480)] {
            let v = serde_json::json!({"File:MIMEType":"video/quicktime","Keys:CreationDate":"2014:01:26 03:00:00Z","Canon:TimeZone":zone});
            let m = parse(v.as_object().unwrap(), Path::new("movie.mov"));
            assert_eq!(m.date_folder.as_deref(), Some("2014/01/01-25"));
            assert!(m.warnings.iter().any(|w| w.contains("maker-note")));
        }
        let v = serde_json::json!({"ExifIFD:DateTimeOriginal":"2014:01:26 03:00:00","Canon:TimeZone":"-08:00","Nikon:TimeZone":"+09:00"});
        assert_eq!(metadata(v).date_folder.as_deref(), Some("2014/01/01-26"));
        let v = serde_json::json!({"ExifIFD:DateTimeOriginal":"2014:01:26 03:00:00","Canon:TimeZone":9999});
        assert!(metadata(v).date_folder.is_none());
    }
    #[test]
    fn utc_video_needs_a_recorded_zone_and_standard_offset_wins() {
        let mut v = serde_json::json!({"File:MIMEType":"video/x-ms-wmv","Keys:CreationDate":"2014:01:26 03:00:00Z"});
        assert!(parse(v.as_object().unwrap(), Path::new("movie.wmv"))
            .date_folder
            .is_none());
        v["ExifIFD:OffsetTimeOriginal"] = serde_json::json!("+02:00");
        v["Canon:TimeZone"] = serde_json::json!("-08:00");
        assert_eq!(
            parse(v.as_object().unwrap(), Path::new("movie.wmv"))
                .date_folder
                .as_deref(),
            Some("2014/01/01-26")
        );
    }
    #[test]
    fn creator_tools_are_hints_not_owners_or_exact_models() {
        assert_eq!(
            metadata(serde_json::json!({"XMP-xmp:CreatorTool":"Facebook for iPhone"}))
                .device
                .as_deref(),
            Some("iPhone")
        );
        for v in [
            serde_json::json!({"XMP-dc:Creator":"Example Owner"}),
            serde_json::json!({"IFD0:Software":"Adobe Photoshop Lightroom"}),
            serde_json::json!({"IFD0:Software":"Picasa"}),
        ] {
            assert!(metadata(v).device.is_none());
        }
        assert_eq!(
            metadata(
                serde_json::json!({"IFD0:Model":"Nikon D800","IFD0:Software":"Facebook for iPhone"})
            )
            .device
            .as_deref(),
            Some("Nikon D800")
        );
    }
    #[test]
    fn synthetic_is_explicit_and_has_no_capture_device_or_date() {
        let v = serde_json::json!({"CBOR:Title":"Generated Image","IFD0:Model":"Camera","ExifIFD:DateTimeOriginal":"2020:01:01 01:02:03"});
        let m = metadata(v);
        assert_eq!(m.content_category.as_deref(), Some("Synthetic"));
        // Synthetic metadata never acquires a capture date/device.
        assert!(m.device.is_none());
        assert!(m.date_folder.is_none());
        assert_ne!(
            metadata(serde_json::json!({"XMP-dc:Title":"Generated Image"}))
                .content_category
                .as_deref(),
            Some("Synthetic")
        );
        assert!(metadata(serde_json::json!({})).content_category.is_none());
    }
    #[test]
    fn metadata_versions_match_even_for_non_media() {
        for path in ["a.txt", "a.jpg", "a.mov"] {
            let m = parse(&Map::new(), Path::new(path));
            assert_eq!(m.interpretation_version, INTERPRETATION_VERSION);
            assert_eq!(
                m.evidence["FamilyArchive:InterpretationVersion"],
                INTERPRETATION_VERSION
            );
        }
    }
    #[test]
    fn raw_cache_reinterprets_each_path_and_is_bounded() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("2000-01-01");
        let b = d.path().join("2001-01-01");
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let a = a.join("a.jpg");
        let b = b.join("b.jpg");
        for p in [&a, &b] {
            std::fs::write(p, "identical bytes").unwrap();
        }
        let mut reader = Reader::default();
        let hash = crate::fsops::hash(&a).unwrap();
        let first = reader.read_hashed(&a, Some(&hash)).unwrap();
        let second = reader.read_hashed(&b, Some(&hash)).unwrap();
        assert_ne!(first.evidence["SourceFile"], second.evidence["SourceFile"]);
        assert_eq!(
            second.evidence["FamilyArchive:PathDateSuggestions"],
            serde_json::json!(["2001-01-01"])
        );
        for n in 0..(CACHE_ENTRIES + 5) {
            reader.cache_raw(&n.to_string(), b"[]");
        }
        assert!(reader.cache.len() <= CACHE_ENTRIES && reader.cache_bytes <= CACHE_BYTES);
        reader.cache_raw("large", &vec![b' '; CACHE_BYTES]);
        reader.cache_raw("next", b"[]");
        assert!(reader.cache_bytes <= CACHE_BYTES && !reader.cache.contains_key("large"));
    }
    #[test]
    fn malformed_or_failed_extraction_never_gains_a_date() {
        let path = Path::new("/2000-01-01/a.jpg");
        for raw in [
            b"broken JSON".as_slice(),
            br#"[{"ExifTool:Error":"invalid","ExifIFD:DateTimeOriginal":"2020:01:01 00:00:00"}]"#,
        ] {
            let m = decode(path, raw, false, "failure").unwrap();
            assert!(m.extraction_error.is_some() && m.date_folder.is_none());
        }
    }
    #[test]
    fn persistent_results_match_one_shot_and_recover_after_child_exit() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("first.txt");
        let b = d.path().join("second.pdf");
        std::fs::write(&a, "plain text\n").unwrap();
        std::fs::write(&b, "%PDF-1.4\n").unwrap();
        let mut reader = Reader::default();
        for p in [&a, &b, &a] {
            let persistent = reader.read(p).unwrap();
            let once = read_once(&std::fs::canonicalize(p).unwrap()).unwrap();
            assert_eq!(persistent.evidence, once.evidence);
            assert_eq!(persistent.extraction_error, once.extraction_error);
        }
        reader.session.as_mut().unwrap().terminate_for_test();
        assert!(reader.read(&a).unwrap().extraction_error.is_some());
        assert!(reader.read(&a).unwrap().extraction_error.is_none());
        let unusual = d.path().join("line\nbreak.txt");
        std::fs::write(&unusual, "text\n").unwrap();
        assert!(reader.read(&unusual).unwrap().extraction_error.is_none());
    }
    #[test]
    fn dates_are_local_and_inline_offset_has_priority() {
        let m = metadata(serde_json::json!({"EXIF:DateTimeOriginal":"2004:07:15 00:30:00+14:00"}));
        assert_eq!(m.date_folder.as_deref(), Some("2004/07/07-15"));
        assert!(
            metadata(serde_json::json!({"EXIF:DateTimeOriginal":"2004:07:15 00:30:00Z"}))
                .date_folder
                .is_none()
        );
        assert_eq!(metadata(serde_json::json!({"EXIF:DateTimeOriginal":"2004:07:15 00:30:00+14:00","EXIF:OffsetTimeOriginal":"-08:00"})).date_folder.as_deref(),Some("2004/07/07-15"));
        assert!(
            metadata(serde_json::json!({"EXIF:DateTimeOriginal":"2023:02:29 00:00:00"}))
                .date_folder
                .is_none()
        );
    }
    #[test]
    fn preserves_gps_and_missing_zone() {
        let m = metadata(
            serde_json::json!({"EXIF:DateTimeOriginal":"2004:07:15 00:30:00","GPS:GPSLatitude":48.85837,"GPS:GPSLongitude":2.294481}),
        );
        assert_eq!(m.latitude, Some(48.85837));
        assert_eq!(m.longitude, Some(2.294481));
        assert_eq!(m.date_folder.as_deref(), Some("2004/07/07-15"));
        assert!(!m.warnings.is_empty());
    }
}

#[cfg(test)]
mod v16_tests {
    use super::*;
    fn m(v: Value) -> Metadata {
        parse(v.as_object().unwrap(), Path::new("a.jpg"))
    }
    #[test]
    fn same_instant_midnight_video_reconciles_and_true_conflict_remains_visible() {
        let v = serde_json::json!({"File:MIMEType":"video/quicktime","Keys:CreationDate":"2013:09:06 20:52:28-07:00","QuickTime:CreateDate":"2013:09:07 03:52:28"});
        let r = m(v.clone());
        assert_eq!(r.date_folder.as_deref(), Some("2013/09/09-06"));
        assert_eq!(
            r.evidence["FamilyArchive:TimezoneReconciliation"]["status"],
            "same-instant"
        );
        let mut bad = v;
        bad["QuickTime:CreateDate"] = serde_json::json!("2013:09:08 03:52:28");
        let r = m(bad);
        assert!(r
            .evidence
            .get("FamilyArchive:TimezoneReconciliation")
            .is_none());
        assert!(r.warnings.iter().any(|w| w.contains("disagree")));
    }
    #[test]
    fn invalid_high_priority_field_does_not_mask_valid_field_and_ties_use_earliest() {
        let r = m(
            serde_json::json!({"ExifIFD:DateTimeOriginal":"bad","XMP-exif:DateTimeOriginal":"2014:06:12 00:00:00"}),
        );
        assert_eq!(r.date_folder.as_deref(), Some("2014/06/06-12"));
        let r = m(
            serde_json::json!({"ExifIFD:DateTimeOriginal":"2014:06:15 00:00:00","EXIF:DateTimeOriginal":"2014:06:12 00:00:00"}),
        );
        assert_eq!(r.date_folder.as_deref(), Some("2014/06/06-12"));
    }
    #[test]
    fn gps_utc_is_not_local_and_does_not_conflict_with_offsetless_camera_day() {
        let r = m(
            serde_json::json!({"Composite:GPSDateTime":"2013:09:15 02:34:25.47Z","ExifIFD:DateTimeOriginal":"2013:09:14 19:34:25"}),
        );
        assert_eq!(r.date_folder.as_deref(), Some("2013/09/09-14"));
        assert_eq!(
            r.evidence["FamilyArchive:GPSUtcEvidence"]["local_day"],
            "unresolved"
        );
        assert!(!r.warnings.iter().any(|w| w.contains("disagree")));
        let r = m(serde_json::json!({"Composite:GPSDateTime":"2013:09:15 02:34:25.47Z"}));
        assert!(r.date_folder.is_none());
    }
    #[test]
    fn gps_component_conflicts_rejected_and_components_work_alone() {
        let r = m(
            serde_json::json!({"Composite:GPSDateTime":"2013:09:15 02:34:25Z","GPS:GPSDateStamp":"2013:09:16","GPS:GPSTimeStamp":"02:34:25"}),
        );
        assert_eq!(
            r.evidence["FamilyArchive:GPSUtcEvidence"]["status"],
            "invalid-or-conflicting"
        );
        let r =
            m(serde_json::json!({"GPS:GPSDateStamp":"2013:09:15","GPS:GPSTimeStamp":"02:34:25"}));
        assert_eq!(
            r.evidence["FamilyArchive:GPSUtcEvidence"]["utc"],
            "2013-09-15T02:34:25+00:00"
        );
    }
    #[test]
    fn reconciliation_tolerance_is_one_second() {
        for (seconds, accepted) in [(27, true), (28, true), (29, true), (30, false)] {
            let r = m(
                serde_json::json!({"File:MIMEType":"video/quicktime","Keys:CreationDate":"2013:09:06 20:52:28-07:00","QuickTime:CreateDate":format!("2013:09:07 03:52:{seconds}")}),
            );
            assert_eq!(
                r.evidence
                    .get("FamilyArchive:TimezoneReconciliation")
                    .is_some(),
                accepted
            );
        }
    }
}
