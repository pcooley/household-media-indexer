use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Metadata {
    #[serde(default)]
    pub content_category: Option<String>,
    #[serde(default)]
    pub extraction_error: Option<String>,
    #[serde(default)]
    pub interpretation_version: u32,
    pub media: bool,
    pub capture_time: Option<String>,
    pub date_folder: Option<String>,
    pub device: Option<String>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub evidence: serde_json::Value,
    pub warnings: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    #[serde(default = "default_location_limit")]
    pub location_request_limit: usize,
    #[serde(default)]
    pub skip_policy: u32,
    pub version: u32,
    #[serde(default)]
    pub performance: crate::performance::Options,
    pub id: String,
    pub mode: String,
    pub source: PathBuf,
    pub source_identity: String,
    pub destination: Option<PathBuf>,
    pub archive_id: Option<String>,
    pub backup: Option<PathBuf>,
    pub backup_id: Option<String>,
    pub backup_identity: Option<String>,
    pub archive_identity: Option<String>,
    pub report: PathBuf,
    pub label: String,
    pub read_only: bool,
    pub offline: bool,
    pub scanned: bool,
    pub planned: bool,
    pub scan_failures: Vec<String>,
    pub created: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub source: PathBuf,
    pub relative: PathBuf,
    pub size: u64,
    pub hash: Option<String>,
    pub destination: Option<String>,
    pub source_stamp: Option<String>,
    pub archive_stamp: Option<String>,
    pub metadata: Option<Metadata>,
    pub duplicate_of: Option<String>,
    pub reused_photos_original: bool,
    pub prior_match: bool,
    pub archived: bool,
    pub backup_verified: Option<String>,
    pub backup_stamp: Option<String>,
    pub cleanup_approved: bool,
    pub deletion_started: bool,
    pub deleted: bool,
    pub read_only: bool,
    pub failure: Option<String>,
    pub filesystem: Option<crate::filemeta::FileMetadata>,
    pub metadata_archive: Option<String>,
    pub metadata_backup: Option<String>,
    pub metadata_restored: bool,
    pub group_id: Option<String>,
    pub group_kind: Option<String>,
    pub group_status: Option<String>,
    pub group_confidence: Option<String>,
    pub group_evidence: Option<String>,
    pub group_role: Option<String>,
    pub group_folder: Option<String>,
    pub group_signature: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stored {
    pub path: String,
    pub hash: String,
    pub size: u64,
    pub batch: String,
    pub stamp: Option<String>,
}

pub fn default_location_limit() -> usize {
    20
}
