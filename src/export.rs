use crate::{catalog::Catalog, fsops, model::now};
use anyhow::{ensure, Context, Result};
use clap::ValueEnum;
use rusqlite::{params, types::ValueRef};
use serde_json::{json, Value};
use std::{fs, io::Write, path::Path};
#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Format {
    Xmp,
    Json,
    Both,
}
fn rows(cat: &Catalog, sql: &str, hash: &str) -> Result<Vec<Value>> {
    let mut q = cat.db.prepare(sql)?;
    let names = q
        .column_names()
        .iter()
        .map(|s| s.to_string())
        .collect::<Vec<_>>();
    let result = q
        .query_map([hash], |r| {
            let mut m = serde_json::Map::new();
            for (i, name) in names.iter().enumerate() {
                let v = match r.get_ref(i)? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(n) => json!(n),
                    ValueRef::Real(n) => json!(n),
                    ValueRef::Text(s) => {
                        let s = String::from_utf8_lossy(s);
                        if matches!(name.as_str(), "metadata" | "evidence" | "details" | "tags") {
                            serde_json::from_str(&s).unwrap_or(json!(s))
                        } else {
                            json!(s)
                        }
                    }
                    ValueRef::Blob(_) => Value::Null,
                };
                m.insert(name.clone(), v);
            }
            Ok(Value::Object(m))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(result)
}
pub fn record(cat: &Catalog, hash: &str) -> Result<Value> {
    let content = rows(cat, "SELECT * FROM content WHERE hash=?", hash)?
        .into_iter()
        .next()
        .context("content not found")?;
    Ok(
        json!({"$schema":"metadata.schema.json","schema_version":7,"content":content,
        "corrections":rows(cat,"SELECT * FROM content_corrections WHERE hash=?",hash)?,
        "copies":rows(cat,"SELECT id,hash,kind,root,relative,volume_identity,archive_id,read_only,status,last_seen,verified_at FROM copies WHERE hash=? ORDER BY id",hash)?,
        "observations":rows(cat,"SELECT * FROM observations WHERE hash=? ORDER BY id",hash)?,
        "history":rows(cat,"SELECT * FROM edits WHERE (entity='content' AND entity_id=?) OR (entity='observations' AND entity_id IN (SELECT id FROM observations WHERE hash=?1)) OR (entity='asset_groups' AND entity_id IN (SELECT group_id FROM asset_members WHERE hash=?1)) ORDER BY id",hash)?,
        "associations":rows(cat,"SELECT g.*,m.observation,m.hash,m.relative,m.role FROM asset_groups g JOIN asset_members m ON m.group_id=g.id WHERE g.id IN (SELECT group_id FROM asset_members WHERE hash=?) ORDER BY g.id,m.observation",hash)?,
        "filesystem_metadata":rows(cat,"SELECT * FROM filesystem_metadata WHERE hash=? ORDER BY observation",hash)?,
        "health":rows(cat,"SELECT * FROM health_results WHERE hash=? ORDER BY checker,version,depth",hash)?,
        "locations":rows(cat,"SELECT l.*,d.details FROM locations l LEFT JOIN location_details d ON d.id=l.id WHERE l.id IN (SELECT lookup_id FROM content WHERE hash=?) ORDER BY l.id",hash)?,
        "privacy":"Contains private filesystem paths and original GPS. No credentials or active deletion permissions are included."}),
    )
}
fn xml(s: &str) -> String {
    crate::report::escape(s)
}
fn xmp(record: &Value) -> (String, Vec<String>) {
    let mut warnings=vec!["XMP contains standard descriptive fields only. JSON retains provenance, ownership, associations, health, geography/attribution, and unmapped fields.".into()];
    let content = &record["content"];
    let corrections = record["corrections"].as_array().and_then(|a| a.first());
    let mut out=String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:exif=\"http://ns.adobe.com/exif/1.0/\" xmlns:photoshop=\"http://ns.adobe.com/photoshop/1.0/\">");
    if let Some(description) = content["description"].as_str() {
        out.push_str(&format!("<dc:description><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:description>",xml(description)));
    }
    if let Some(tags) = corrections.and_then(|c| c["tags"].as_array()) {
        out.push_str("<dc:subject><rdf:Bag>");
        for tag in tags.iter().filter_map(Value::as_str) {
            out.push_str(&format!("<rdf:li>{}</rdf:li>", xml(tag)))
        }
        out.push_str("</rdf:Bag></dc:subject>");
    }
    if let Some(date) = corrections.and_then(|c| c["capture_date"].as_str()) {
        if date.len() >= 19 {
            out.push_str(&format!(
                "<exif:DateTimeOriginal>{}</exif:DateTimeOriginal>",
                xml(date)
            ))
        } else if date.len() == 10 {
            out.push_str(&format!(
                "<photoshop:DateCreated>{}</photoshop:DateCreated>",
                xml(date)
            ))
        } else {
            warnings.push(
                "Partial capture date retained in JSON; no more precise XMP date invented".into(),
            );
        }
    }
    out.push_str("</rdf:Description></rdf:RDF></x:xmpmeta>");
    (out, warnings)
}
pub fn execute(
    cat: &Catalog,
    batch: Option<&str>,
    hash: Option<&str>,
    destination: &Path,
    format: Format,
) -> Result<()> {
    let destination = fsops::prospective(destination)?;
    ensure!(
        !destination.exists(),
        "export destination must be a new folder; collisions are not overwritten"
    );
    let mut roots = cat.db.prepare("SELECT DISTINCT root FROM copies")?;
    for root in roots.query_map([], |r| r.get::<_, String>(0))? {
        crate::workflow::separate(&destination, &fsops::prospective(Path::new(&root?))?)?;
    }
    if let Some(hash) = hash {
        crate::metadata::valid_hash(hash)?;
    }
    let parent = destination.parent().context("export parent")?;
    fs::create_dir_all(parent)?;
    let temp = tempfile::Builder::new()
        .prefix("metadata-export-")
        .tempdir_in(parent)?;
    let schema_path = temp.path().join("metadata.schema.json");
    fs::write(&schema_path, include_str!("../docs/metadata.schema.json"))?;
    fs::File::open(&schema_path)?.sync_all()?;
    let tx = cat.db.unchecked_transaction()?;
    let mut manifest = fs::File::create(temp.path().join("manifest.json"))?;
    write!(manifest,"{{\"schema_version\":7,\"generated_at\":{},\"privacy\":\"Private paths and GPS; not uploaded\",\"records\":[",serde_json::to_string(&now())?)?;
    let mut cursor = String::new();
    let mut count = 0;
    loop {
        use rusqlite::OptionalExtension;
        crate::run::check()?;
        let next:Option<String>=cat.db.query_row("SELECT hash FROM content WHERE hash>? AND (?2 IS NULL OR hash=?2) AND (?3 IS NULL OR hash IN (SELECT hash FROM observations WHERE batch=?3)) ORDER BY hash LIMIT 1",params![cursor,hash,batch],|r|r.get(0)).optional()?;
        let Some(hash) = next else { break };
        cursor = hash.clone();
        let data = record(cat, &hash)?;
        let path = temp.path().join(format!("{hash}.json"));
        let mut out = fs::File::create(&path)?;
        serde_json::to_writer_pretty(&mut out, &data)?;
        out.sync_all()?;
        let parsed: Value = serde_json::from_reader(fs::File::open(&path)?)?;
        validate_record(&parsed, &hash)?;
        let mut files = vec![json!({"path":format!("{hash}.json"),"sha256":fsops::hash(&path)?})];
        let mut warnings = vec![];
        if matches!(format, Format::Xmp | Format::Both) {
            let (text, w) = xmp(&data);
            warnings = w;
            let path = temp.path().join(format!("{hash}.xmp"));
            let mut out = fs::File::create(&path)?;
            out.write_all(text.as_bytes())?;
            out.sync_all()?;
            let checker = crate::validator::executable("xmllint").context(
                "xmllint is required to validate XMP exports; use --format json if unavailable",
            )?;
            let validation = crate::validator::run(
                &checker,
                &[
                    "--nonet".into(),
                    "--noout".into(),
                    fsops::path_string(&path)?,
                ],
                30,
            )?;
            ensure!(
                validation.success,
                "generated XMP did not validate: {}",
                validation.diagnostic
            );
            files.push(json!({"path":format!("{hash}.xmp"),"sha256":fsops::hash(&path)?}));
        }
        let selected: Vec<_> = data["observations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|o| batch.is_none_or(|b| o["batch"] == b))
            .map(|o| json!({"observation":o["id"],"copy_id":o["copy_id"]}))
            .collect();
        if count > 0 {
            write!(manifest, ",")?;
        }
        serde_json::to_writer(
            &mut manifest,
            &json!({"hash":hash,"selected_provenance":selected,"files":files,"warnings":warnings}),
        )?;
        count += 1;
    }
    ensure!(count > 0, "no catalog records match export scope");
    write!(manifest, "]}}")?;
    manifest.sync_all()?;
    tx.commit()?;
    fsops::sync_dir(temp.path())?;
    fsops::publish(temp.path(), &destination)?;
    fsops::sync_dir(parent)?;
    println!("Exported {count} content records to {}. XMP always includes complete JSON and a manifest; originals unchanged.",destination.display());
    Ok(())
}
pub fn correction(cat: &Catalog, hash: &str, field: &str, value: &str) -> Result<()> {
    crate::metadata::valid_hash(hash)?;
    ensure!(
        matches!(field, "tags" | "capture_date"),
        "unsupported correction field"
    );
    let value = if field == "tags" {
        let mut tags: Vec<String> =
            serde_json::from_str(value).context("tags must be a JSON array of strings")?;
        tags.sort();
        tags.dedup();
        serde_json::to_string(&tags)?
    } else {
        valid_date(value)?;
        value.into()
    };
    let tx = cat.db.unchecked_transaction()?;
    tx.execute(
        "INSERT OR IGNORE INTO content_corrections(hash) VALUES(?)",
        [hash],
    )?;
    let old: Option<String> = tx.query_row(
        &format!("SELECT {field} FROM content_corrections WHERE hash=?"),
        [hash],
        |r| r.get(0),
    )?;
    tx.execute(
        &format!("UPDATE content_corrections SET {field}=? WHERE hash=?"),
        params![value, hash],
    )?;
    tx.execute("INSERT INTO edits(entity,entity_id,field,old_value,new_value,changed_at) VALUES('content',?,?,?,?,?)",params![hash,field,old,value,now()])?;
    tx.commit()?;
    Ok(())
}
fn valid_date(s: &str) -> Result<()> {
    let valid = match s.len() {
        4 => s.parse::<i32>().is_ok_and(|y| (1..=9999).contains(&y)),
        7 => chrono::NaiveDate::parse_from_str(&format!("{s}-01"), "%Y-%m-%d").is_ok(),
        10 => chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok(),
        _ => {
            chrono::DateTime::parse_from_rfc3339(s).is_ok()
                || chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f").is_ok()
        }
    };
    ensure!(valid,"capture_date must be ISO year, year-month, date, or local/RFC3339 timestamp; no offset is inferred");
    Ok(())
}
fn validate_record(record: &Value, hash: &str) -> Result<()> {
    ensure!(
        record["schema_version"] == 7 && record["$schema"] == "metadata.schema.json",
        "invalid export schema version"
    );
    ensure!(
        record["content"].is_object() && record["content"]["hash"] == hash,
        "invalid exported content identity"
    );
    crate::metadata::valid_hash(hash)?;
    ensure!(
        record["content"]["size"].as_u64().is_some(),
        "invalid content size"
    );
    ensure!(record["privacy"].is_string(), "missing privacy notice");
    for field in [
        "corrections",
        "copies",
        "observations",
        "history",
        "associations",
        "health",
        "locations",
        "filesystem_metadata",
    ] {
        let rows = record[field].as_array().context("missing export array")?;
        ensure!(
            rows.iter().all(Value::is_object),
            "invalid export row in {field}"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn dates_do_not_invent_precision() {
        for date in [
            "2004",
            "2004-07",
            "2004-07-15",
            "2004-07-15T01:02:03",
            "2004-07-15T01:02:03+14:00",
        ] {
            super::valid_date(date).unwrap();
        }
        assert!(super::valid_date("2023-02-29").is_err());
    }
}
