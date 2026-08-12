use rfd::FileDialog;
use std::path::PathBuf;

/// Supported file types for FlexRay log data
pub const LOG_FILE_FILTERS: &[(&str, &[&str])] = &[
    ("FlexRay Logs (CSV)", &["csv"]),
    ("CSV Files", &["csv"]),
    ("All Files", &["*"]),
];

/// Supported file types for cluster files
pub const CLUSTER_FILE_FILTERS: &[(&str, &[&str])] = &[
    ("Cluster Files", &["json", "dbc"]),
    ("All Files", &["*"]),
];

/// Supported file types for wideband firmware
pub const FIRMWARE_FILE_FILTERS: &[(&str, &[&str])] = &[
    ("Firmware binary", &["bin"]),
    ("SREC firmware", &["srec", "s19"]),
    ("All Files", &["*"]),
];

/// File dialog helper for DERMO
pub struct FileDialogs;

impl FileDialogs {
    /// Open a file dialog for selecting a FlexRay log file
    pub fn open_log_file() -> Option<PathBuf> {
        FileDialog::new()
            .add_filter("FlexRay Logs (CSV)", &["csv"])
            .add_filter("CSV Files", &["csv"])
            .add_filter("All Files", &["*"])
            .set_title("Open FlexRay Log File")
            .pick_file()
    }

    /// Deprecated alias for `open_log_file`.
    pub fn open_can_file() -> Option<PathBuf> {
        Self::open_log_file()
    }

    /// Open a file dialog for selecting a cluster file
    pub fn open_cluster_file() -> Option<PathBuf> {
        FileDialog::new()
            .add_filter("Cluster Files", &["json", "dbc"])
            .set_title("Open Cluster File")
            .pick_file()
    }

    /// Open a file dialog for saving a cluster file
    pub fn save_cluster_file() -> Option<PathBuf> {
        FileDialog::new()
            .add_filter("Cluster Files", &["json", "dbc"])
            .set_title("Save Cluster File")
            .set_file_name("untitled.json")
            .save_file()
    }

    /// Open a file dialog for selecting wideband firmware (.bin or .srec)
    pub fn open_firmware_file() -> Option<PathBuf> {
        FileDialog::new()
            .add_filter("Firmware binary", &["bin"])
            .add_filter("SREC firmware", &["srec", "s19"])
            .add_filter("All Files", &["*"])
            .set_title("Select Wideband Firmware")
            .pick_file()
    }

    /// Open a file dialog for exporting data
    pub fn export_csv_file() -> Option<PathBuf> {
        FileDialog::new()
            .add_filter("CSV Files", &["csv"])
            .add_filter("All Files", &["*"])
            .set_title("Export to CSV")
            .set_file_name("export.csv")
            .save_file()
    }

    /// Open multiple files for FlexRay logs
    pub fn open_multiple_log_files() -> Option<Vec<PathBuf>> {
        FileDialog::new()
            .add_filter("CSV Files", &["csv"])
            .add_filter("All Files", &["*"])
            .set_title("Open FlexRay Log Files")
            .pick_files()
    }

    /// Save savestate file
    pub fn save_savestate_file() -> Option<PathBuf> {
        FileDialog::new()
            .add_filter("Savestate", &["json"])
            .add_filter("All Files", &["*"])
            .set_title("Save Savestate")
            .set_file_name("savestate.json")
            .save_file()
    }

    /// Open savestate file
    pub fn open_savestate_file() -> Option<PathBuf> {
        FileDialog::new()
            .add_filter("Savestate", &["json"])
            .add_filter("All Files", &["*"])
            .set_title("Load Savestate")
            .pick_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Note: These tests will open actual file dialogs, so they're disabled by default
    // Run them manually when needed

    #[test]
    #[ignore]
    fn test_open_can_file_dialog() {
        if let Some(path) = FileDialogs::open_can_file() {
            println!("Selected file: {:?}", path);
        }
    }

    #[test]
    #[ignore]
    fn test_open_cluster_file_dialog() {
        if let Some(path) = FileDialogs::open_cluster_file() {
            println!("Selected file: {:?}", path);
        }
    }
}
