//! Archive extraction safety guards: zip-bomb limits, path traversal checks, and
//! Windows Mark-of-the-Web (`Zone.Identifier`) propagation.

use std::fs;
use std::path::Path;

use super::ArchiveError;

/// Maximum allowed ratio of uncompressed output to compressed archive size (when archive size > 64 KiB).
pub(crate) const MAX_EXPANSION_RATIO: u64 = 100;
/// Maximum total extracted bytes allowed in a single extraction (16 GiB).
pub(crate) const MAX_EXTRACT_BYTES: u64 = 16 * 1024 * 1024 * 1024;
/// Maximum number of entries allowed in a single archive.
pub(crate) const MAX_ARCHIVE_ENTRIES: usize = 2_000_000;
/// Minimum archive size before expansion-ratio checks apply (tiny valid files can compress > 100x).
const RATIO_MIN_ARCHIVE_BYTES: u64 = 64 * 1024;

/// Rejects archives whose entry count, total declared size, or expansion ratio exceeds safety limits.
pub(crate) fn check_bomb_limits(
    archive_bytes: u64,
    declared_bytes: u64,
    entries: usize,
) -> Result<(), ArchiveError> {
    if entries > MAX_ARCHIVE_ENTRIES {
        return Err(ArchiveError::UnsupportedMethod {
            method: format!(
                "archive exceeds maximum entry limit ({entries} > {MAX_ARCHIVE_ENTRIES})"
            ),
        });
    }
    if declared_bytes > MAX_EXTRACT_BYTES {
        return Err(ArchiveError::UnsupportedMethod {
            method: format!(
                "archive exceeds maximum extraction size ({declared_bytes} > {MAX_EXTRACT_BYTES})"
            ),
        });
    }
    if archive_bytes >= RATIO_MIN_ARCHIVE_BYTES
        && declared_bytes > archive_bytes.saturating_mul(MAX_EXPANSION_RATIO)
    {
        return Err(ArchiveError::UnsupportedMethod {
            method: format!(
                "archive expansion ratio exceeds {MAX_EXPANSION_RATIO}x ({declared_bytes} bytes from {archive_bytes} bytes)"
            ),
        });
    }
    Ok(())
}

/// Rejects archive entry paths containing traversal (`..`), absolute roots, drive prefixes, or `:`.
pub(crate) fn validate_entry_path(raw: &str) -> Result<(), ArchiveError> {
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err(ArchiveError::UnsupportedMethod {
            method: format!("unsafe absolute archive path: {raw}"),
        });
    }
    for part in raw.split(['/', '\\']) {
        if part == ".." || part.contains(':') {
            return Err(ArchiveError::UnsupportedMethod {
                method: format!("unsafe archive entry path: {raw}"),
            });
        }
    }
    Ok(())
}

/// Copies the `:Zone.Identifier` alternate data stream from `archive` to `extracted` on Windows
/// so downloaded archives keep Mark-of-the-Web on extracted files.
pub(crate) fn copy_zone_identifier(archive: &Path, extracted: &Path) {
    #[cfg(windows)]
    {
        let mut src_ads = archive.as_os_str().to_os_string();
        src_ads.push(":Zone.Identifier");
        let Ok(zone_bytes) = fs::read(Path::new(&src_ads)) else {
            return;
        };
        let mut dst_ads = extracted.as_os_str().to_os_string();
        dst_ads.push(":Zone.Identifier");
        let _ = fs::write(Path::new(&dst_ads), zone_bytes);
    }
    #[cfg(not(windows))]
    {
        let _ = (archive, extracted);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::{ArchiveKind, ExtractOptions, edit, list_path};
    use std::io::Write;
    use std::sync::atomic::AtomicBool;
    use zip::write::SimpleFileOptions;

    #[test]
    fn zip_bomb_ratio_and_size_guards_reject_excessive_expansion() {
        assert!(check_bomb_limits(100_000, 1_000_000, 10).is_ok());
        assert!(check_bomb_limits(100_000, 20_000_000, 10).is_err());
        assert!(check_bomb_limits(100_000, MAX_EXTRACT_BYTES + 1, 1).is_err());
        assert!(check_bomb_limits(100_000, 1024, MAX_ARCHIVE_ENTRIES + 1).is_err());
    }

    #[test]
    fn path_traversal_rejects_escape_and_ads_colon() {
        assert!(validate_entry_path("docs/readme.txt").is_ok());
        assert!(validate_entry_path("../evil.exe").is_err());
        assert!(validate_entry_path("a/../../evil.exe").is_err());
        assert!(validate_entry_path("/etc/passwd").is_err());
        assert!(validate_entry_path(r"C:\Windows\System32\cmd.exe").is_err());
        assert!(validate_entry_path("file.txt:Zone.Identifier").is_err());
    }

    #[test]
    fn zip_edit_add_rename_mkdir_delete_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let archive_path = tmp.path().join("test.zip");
        {
            let f = fs::File::create(&archive_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("keep.txt", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"keep-bytes").unwrap();
            zw.start_file("drop.txt", SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"drop-bytes").unwrap();
            zw.finish().unwrap();
        }

        let extra = tmp.path().join("extra.txt");
        fs::write(&extra, b"added-bytes").unwrap();
        let add_res = edit::zip_add(&archive_path, &[extra], "sub").unwrap();
        assert_eq!(add_res.added_files, 1);

        let mkdir_res = edit::zip_create_dir(&archive_path, "empty_dir").unwrap();
        assert_eq!(mkdir_res.added_dirs, 1);

        let ren_res = edit::zip_rename(&archive_path, "sub/extra.txt", "sub/renamed.txt").unwrap();
        assert_eq!(ren_res.renamed, 1);

        let del_res = edit::zip_delete(&archive_path, &["drop.txt".to_owned()]).unwrap();
        assert_eq!(del_res.removed, 1);

        let listing = list_path(ArchiveKind::Zip, &archive_path, 100, &|b| {
            String::from_utf8_lossy(b).into_owned()
        })
        .unwrap();
        let names: Vec<&str> = listing.items.iter().map(|i| i.path.as_str()).collect();
        assert!(names.contains(&"keep.txt"));
        assert!(names.contains(&"sub/renamed.txt"));
        assert!(names.contains(&"empty_dir"));
        assert!(!names.contains(&"drop.txt"));
    }

    #[cfg(windows)]
    #[test]
    fn zone_identifier_propagates_to_extracted_file() {
        let tmp = tempfile::tempdir().unwrap();
        let archive_path = tmp.path().join("motw.zip");
        let extracted = tmp.path().join("out.txt");
        fs::write(&archive_path, b"zip").unwrap();
        fs::write(&extracted, b"payload").unwrap();

        let mut ads = archive_path.as_os_str().to_os_string();
        ads.push(":Zone.Identifier");
        fs::write(Path::new(&ads), b"[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();

        copy_zone_identifier(&archive_path, &extracted);

        let mut dst_ads = extracted.as_os_str().to_os_string();
        dst_ads.push(":Zone.Identifier");
        let got = fs::read_to_string(Path::new(&dst_ads)).unwrap();
        assert!(got.contains("ZoneId=3"));
    }

    #[test]
    fn iso_detection_and_corrupt_error() {
        assert_eq!(
            crate::archive::archive_kind("win11.iso"),
            Some(ArchiveKind::Iso)
        );
        let tmp = tempfile::tempdir().unwrap();
        let bad_iso = tmp.path().join("bad.iso");
        fs::write(&bad_iso, b"not-an-iso").unwrap();
        let cancel = AtomicBool::new(false);
        let opts = ExtractOptions {
            cancel: &cancel,
            progress: &|_| {},
            decode_legacy: &|b| String::from_utf8_lossy(b).into_owned(),
            password: None,
            workers: 1,
        };
        assert!(crate::archive::extract(&bad_iso, tmp.path(), ArchiveKind::Iso, &opts).is_err());
    }
}
