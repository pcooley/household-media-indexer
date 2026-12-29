//! Versioned, narrow exclusions. Never delete skipped originals or treat them as backed up.
use std::path::Path;
pub const POLICY: u32 = 1;
pub fn reason(relative: &Path, policy: u32) -> Option<&'static str> {
    if policy != POLICY {
        return None;
    }
    let name = relative.file_name()?.to_str()?;
    match name.to_ascii_lowercase().as_str() {
        "thumbs.db" | "thumbs.db:encryptable" | "ehthumbs.db" | "ehthumbs_vista.db" => {
            return Some("windows-thumbnail-cache")
        }
        "desktop.ini" => return Some("windows-folder-settings"),
        ".picasa.ini" | "picasa.ini" => return Some(
            "picasa-metadata-user-exclusion (may contain edits, captions, or tags; not preserved)",
        ),
        _ => {}
    }
    match name {
        ".DS_Store" | ".localized" | ".LSOverride" => return Some("macos-folder-settings"),
        ".directory" => return Some("kde-folder-settings"),
        _ => {}
    }
    let components: Vec<_> = relative.iter().filter_map(|p| p.to_str()).collect();
    if components.len() > 1 && matches!(components[0], ".Spotlight-V100" | ".fseventsd") {
        return Some("macos-index-or-event-cache");
    }
    for parts in components.windows(3) {
        if parts[0] == ".cache" && parts[1] == "thumbnails" {
            return Some("freedesktop-thumbnail-cache");
        }
        if parts[0] == ".thumbnails"
            && matches!(
                parts[1],
                "normal" | "large" | "x-large" | "xx-large" | "fail"
            )
        {
            return Some("legacy-thumbnail-cache");
        }
    }
    let windows_cache = components.windows(4).any(|p| {
        p[0].eq_ignore_ascii_case("Microsoft")
            && p[1].eq_ignore_ascii_case("Windows")
            && p[2].eq_ignore_ascii_case("Explorer")
    });
    let lower = name.to_ascii_lowercase();
    if windows_cache
        && lower.ends_with(".db")
        && (lower.starts_with("thumbcache_") || lower.starts_with("iconcache_"))
    {
        return Some("windows-explorer-cache");
    }
    None
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn narrow_rules_preserve_metadata_and_personal_files() {
        for p in [
            "a/Thumbs.db",
            "a/DESKTOP.INI",
            ".picasa.ini",
            ".DS_Store",
            ".Spotlight-V100/index",
            ".cache/thumbnails/normal/a.png",
            "a/.thumbnails/large/b.png",
            "AppData/Local/Microsoft/Windows/Explorer/thumbcache_256.db",
        ] {
            assert!(reason(Path::new(p), POLICY).is_some(), "{p}");
        }
        for p in [
            "photo.xmp",
            "photo.aae",
            "._photo.jpg",
            "__MACOSX/._photo.jpg",
            "settings.ini",
            "photos.db",
            "thumbcache_256.db",
            ".cache/unsaved.jpg",
            ".Trash/photo.jpg",
            ".picasaoriginals/photo.jpg",
            ".DocumentRevisions-V100/photo",
            "Other/.Spotlight-V100/photo",
            "photo.tmp",
        ] {
            assert!(reason(Path::new(p), POLICY).is_none(), "{p}");
        }
        assert!(reason(Path::new("Thumbs.db"), 0).is_none());
    }
}
