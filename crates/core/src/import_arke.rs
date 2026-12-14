//! One-time, opt-in import of settings from an existing Arke installation (`%APPDATA%\Arke`)
//! into RustyArke (`%APPDATA%\RustyArke`). Never runs automatically.

use std::fs;
use std::io;
use std::path::Path;

const FILES_TO_IMPORT: [&str; 2] = ["settings.json", "folder_views.json"];

/// Copies Arke settings into `rustyarke_roaming` only if `rustyarke_roaming/settings.json` does
/// not already exist. Returns `Ok(true)` if at least one file was imported.
pub fn import_arke_settings(arke_roaming: &Path, rustyarke_roaming: &Path) -> io::Result<bool> {
    if rustyarke_roaming.join("settings.json").exists() {
        return Ok(false);
    }
    if !arke_roaming.join("settings.json").exists() {
        return Ok(false);
    }
    fs::create_dir_all(rustyarke_roaming)?;
    let mut imported = false;
    for name in FILES_TO_IMPORT {
        let src = arke_roaming.join(name);
        let dst = rustyarke_roaming.join(name);
        if src.is_file() && !dst.exists() {
            fs::copy(&src, &dst)?;
            imported = true;
        }
    }
    Ok(imported)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opt_in_import_copies_only_when_target_is_fresh() {
        let tmp = tempfile::tempdir().unwrap();
        let arke = tmp.path().join("Arke");
        let rusty = tmp.path().join("RustyArke");
        fs::create_dir_all(&arke).unwrap();
        fs::write(arke.join("settings.json"), br#"{"theme":"dark"}"#).unwrap();
        fs::write(arke.join("folder_views.json"), br"{}").unwrap();

        assert!(import_arke_settings(&arke, &rusty).unwrap());
        assert!(rusty.join("settings.json").exists());
        assert!(rusty.join("folder_views.json").exists());
        // Second call is a no-op because RustyArke already has settings.json.
        assert!(!import_arke_settings(&arke, &rusty).unwrap());
    }
}
