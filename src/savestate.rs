//! Savestate JSON written by the GUI ("Save Savestate…") — shared with the MCP server.

use serde::{Deserialize, Serialize};

/// Snapshot of window layout, chart signals, bit visualizer quadrants, and file paths.
#[derive(Serialize, Deserialize, Default, Clone)]
pub struct Savestate {
    #[serde(default, alias = "can_file_path")]
    pub log_file_path: Option<String>,
    #[serde(default)]
    pub cluster_file_path: Option<String>,
    #[serde(default)]
    pub chart_signals: Vec<String>,
    /// MCP AI watch list (`MCP Signals` panel / `dermo_set_mcp_watch_signals`).
    #[serde(default)]
    pub mcp_watch_signals: Vec<String>,
    /// Each quadrant: (msg_id, bus)
    #[serde(default)]
    pub bit_visualizer_quadrants: Vec<(u32, u8)>,
    #[serde(default)]
    pub playback_position: Option<f32>,
    #[serde(default)]
    pub show_messages: bool,
    #[serde(default)]
    pub show_charts: bool,
    #[serde(default)]
    pub show_bit_visualizer: bool,
    #[serde(default)]
    pub show_hardware_manager: bool,
    #[serde(default)]
    pub show_live_messages: bool,
    #[serde(default)]
    pub show_message_sender: bool,
    #[serde(default)]
    pub show_message_stats: bool,
    #[serde(default)]
    pub show_pattern_analyzer: bool,
    #[serde(default)]
    pub show_log: bool,
    #[serde(default)]
    pub layout_ini: String,
}
