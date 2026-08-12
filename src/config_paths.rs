//! Application config and log paths (`flexray-viz` with legacy `can-viz` migration).

use std::fs;
use std::path::PathBuf;

const LEGACY_CONFIG_DIR: &str = "can-viz";
const CONFIG_DIR: &str = "flexray-viz";

pub fn config_root() -> Option<PathBuf> {
    dirs::config_dir().map(|p| p.join(CONFIG_DIR))
}

pub fn settings_path() -> Option<PathBuf> {
    config_root().map(|p| p.join("settings.json"))
}

pub fn layout_path() -> Option<PathBuf> {
    config_root().map(|p| p.join("layout.ini"))
}

pub fn log_file_path() -> Option<PathBuf> {
    dirs::data_local_dir()
        .or_else(dirs::config_dir)
        .map(|p| p.join(CONFIG_DIR).join("dermo.log"))
}

/// Copy `can-viz/settings.json` and `layout.ini` into `flexray-viz/` once when the new tree is empty.
pub fn migrate_config_from_legacy() {
    let Some(config_dir) = dirs::config_dir() else {
        return;
    };
    let legacy_root = config_dir.join(LEGACY_CONFIG_DIR);
    let new_root = config_dir.join(CONFIG_DIR);
    let new_settings = new_root.join("settings.json");
    if new_settings.exists() {
        return;
    }
    let legacy_settings = legacy_root.join("settings.json");
    if !legacy_settings.exists() {
        return;
    }
    let _ = fs::create_dir_all(&new_root);
    for name in ["settings.json", "layout.ini"] {
        copy_if_missing(legacy_root.join(name), new_root.join(name));
    }
}

fn copy_if_missing(from: PathBuf, to: PathBuf) {
    if from.exists() && !to.exists() {
        let _ = fs::copy(&from, &to);
    }
}
