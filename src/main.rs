#![cfg_attr(target_os = "windows", windows_subsystem = "console")]

#[cfg(target_os = "windows")]
extern "system" {
    fn FreeConsole() -> i32;
}

use dermo::core::{FrMessage, FrPayload, ClusterFile};
use dermo::decode::SignalDecoder;
use dermo::playback::{messages_in_time_window, PlaybackEngine};
use dermo::hardware::FlexRayManagerCollection;
use dermo::hardware::flexray_manager::ManagerMessage;
use dermo::hardware::flexray_interface::InterfaceType;
use dermo::plugins::{PluginContext, PluginRegistry};
use dermo::mcp::{McpAppContext, McpAppContextHandle, McpPlaybackCommand, McpPlaybackSnapshot};
use dermo::savestate::Savestate;
use dermo::ui::{MessageListWindow, FileDialogs, MultiSignalGraph, HardwareManagerWindow, LiveModeAction, LiveMessageWindow, MessageSenderWindow, MessageStatsWindow, PatternAnalyzerWindow, ShortcutManager, ShortcutAction, ExportDialog, AboutDialog, BitVisualizerWindow, SignalInfo, LogWindow, EmbeddedMcpPanel, parse_signal_chart_key, render_mcp_signals_window};
use dermo::ui::statistics::{MessageStatistics, PatternAnalyzer};
use chrono::{DateTime, Duration};
use imgui::{Condition, Context, FontConfig, FontGlyphRanges, FontSource};
use imgui_winit_support::{HiDpiMode, WinitPlatform};
use winit::event::{Event, WindowEvent, KeyEvent, ElementState};
use winit::event_loop::EventLoop;
use winit::keyboard::{PhysicalKey, ModifiersState};
use ttf_noto_sans::REGULAR as NOTO_SANS_REGULAR;
use winit::window::{WindowBuilder, Icon};
use std::collections::{HashSet, HashMap};

use glutin::prelude::*;
use glutin::display::GetGlDisplay;
use glutin_winit::{DisplayBuilder, GlWindow};
use raw_window_handle::HasRawWindowHandle;
use glow::HasContext;

use std::time::Instant;
use std::sync::{Arc, Mutex};
use tracing::{info, error};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::fs;
use std::path::PathBuf;
use serde::{Deserialize, Serialize};

/// U+221E (∞) — not present in ImGui’s default Proggy font; merged from Noto Sans below.
const INFINITY_GLYPH_RANGE: &[u32] = &[0x221E, 0x221E, 0];

struct AppState {
    messages: Vec<FrMessage>,
    /// Optional second recording for chart overlay (same DBC decode; alignment via charts panel).
    messages_secondary: Vec<FrMessage>,
    playback: PlaybackEngine,
    message_list: MessageListWindow,
    /// Secondary CAN log — History list for picking messages to chart as `~B` series.
    message_list_secondary: MessageListWindow,
    charts: MultiSignalGraph,
    hardware_manager: HardwareManagerWindow,
    live_message_window: LiveMessageWindow,
    message_sender: MessageSenderWindow,
    initial_data_populated: bool,  // Track if we've done initial population
    /// When true, update_graphs runs even when paused (e.g. after timeline scrub)
    seek_triggered_ui_update: bool,
    // Phase 6 components
    message_stats: MessageStatsWindow,
    pattern_analyzer: PatternAnalyzerWindow,
    shortcut_manager: ShortcutManager,
    export_dialog: ExportDialog,
    about_dialog: AboutDialog,
    // Bit visualizer
    bit_visualizer: BitVisualizerWindow,
    // Log window
    log_window: LogWindow,
    cluster_file: ClusterFile,
    signal_decoder: SignalDecoder,
    file_loaded: bool,
    file_secondary_loaded: bool,
    cluster_loaded: bool,
    show_file_open_pending: bool,
    show_secondary_log_open_pending: bool,
    show_cluster_open_pending: bool,
    show_save_savestate_pending: bool,
    show_load_savestate_pending: bool,
    status_message: Option<String>,
    // Incremental chart data loading
    pending_signal_loads: std::collections::HashMap<String, usize>,  // signal_name -> current message index
    // Window visibility
    show_messages: bool,
    /// Messages (B) panel when a secondary log is loaded
    show_messages_secondary: bool,
    show_charts: bool,
    show_hardware_manager: bool,
    show_live_messages: bool,
    show_message_sender: bool,
    // Phase 6 window visibility
    show_message_stats: bool,
    show_pattern_analyzer: bool,
    show_shortcuts: bool,
    // Bit visualizer visibility
    show_bit_visualizer: bool,
    // Log window
    show_log: bool,
    // Recently opened files (paths)
    recent_log_files: Vec<String>,
    recent_cluster_files: Vec<String>,
    recent_savestates: Vec<String>,
    // Savestate loading: apply when CAN load completes
    pending_savestate: Option<Savestate>,
    // Layout to apply next frame (needs imgui context)
    pending_layout_apply: Option<String>,
    // CAN hardware manager
    flexray_collection: FlexRayManagerCollection,
    // Plugins
    plugin_registry: PluginRegistry,
    plugin_send_queue: Vec<(u8, FrMessage)>,
    /// Combined live + playback messages for plugins (built each frame)
    plugin_message_buffer: Vec<ManagerMessage>,
    // Async loading state
    loading: bool,
    loading_progress: f32,
    loading_total: usize,
    loading_receiver: Option<Receiver<LoadingUpdate>>,
    /// Receiver for background stats/analyzer results
    analysis_receiver: Option<Receiver<(MessageStatistics, PatternAnalyzer)>>,
    /// Embedded MCP HTTP server (Plugins menu)
    embedded_mcp: EmbeddedMcpPanel,
    /// Shared snapshot for embedded MCP tools (current CAN log + DBC in memory).
    mcp_app_context: McpAppContextHandle,
    /// Same Arc as inside [`McpAppContext::mcp_watch_signals`] — MCP AI batch list.
    mcp_watch_signals: Arc<Mutex<Vec<String>>>,
    mcp_signal_add_buffer: String,
    show_mcp_signals: bool,
}

/// Which recording a load operation targets.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LoadingKind {
    Primary,
    Secondary,
}

/// Messages for async loading
enum LoadingUpdate {
    /// Progress(current_bytes, total_bytes) - for CSV, total_bytes is file size
    Progress(LoadingKind, usize, usize),
    /// Chunk of messages (streaming - UI updates immediately)
    Chunk(LoadingKind, Vec<FrMessage>),
    /// Load complete (path only - messages already sent via Chunk)
    Complete(LoadingKind, String),
    Error(String),
}

/// Persistent application settings
#[derive(Serialize, Deserialize, Default)]
struct AppSettings {
    show_messages: bool,
    #[serde(default = "default_show_messages_secondary")]
    show_messages_secondary: bool,
    show_charts: bool,
    show_hardware_manager: bool,
    show_live_messages: bool,
    show_message_sender: bool,
    show_message_stats: bool,
    show_pattern_analyzer: bool,
    show_shortcuts: bool,
    show_bit_visualizer: bool,
    show_log: bool,
    #[serde(default, alias = "recent_can_files")]
    recent_log_files: Vec<String>,
    #[serde(default)]
    recent_cluster_files: Vec<String>,
    #[serde(default)]
    recent_savestates: Vec<String>,
    #[serde(default = "default_mcp_embedded_port")]
    mcp_embedded_port: u16,
    #[serde(default)]
    mcp_embedded_http_json: bool,
    #[serde(default)]
    show_mcp_signals: bool,
}

fn default_mcp_embedded_port() -> u16 {
    8765
}

fn default_show_messages_secondary() -> bool {
    true
}

const MAX_RECENT_FILES: usize = 10;

impl AppSettings {
    fn config_path() -> Option<PathBuf> {
        dermo::config_paths::settings_path()
    }

    fn load() -> Self {
        if let Some(path) = Self::config_path() {
            if path.exists() {
                if let Ok(contents) = fs::read_to_string(&path) {
                    if let Ok(settings) = serde_json::from_str(&contents) {
                        return settings;
                    }
                }
            }
        }
        // Return default with bit visualizer enabled
        Self {
            show_messages: true,
            show_messages_secondary: true,
            show_charts: true,
            show_bit_visualizer: true,
            ..Default::default()
        }
    }

    fn save(&self) {
        if let Some(path) = Self::config_path() {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(json) = serde_json::to_string_pretty(self) {
                let _ = fs::write(&path, json);
            }
        }
    }
}

impl AppState {
    fn new() -> Self {
        // Load persisted settings
        let settings = AppSettings::load();

        let mut mcp_inner = McpAppContext::default();
        mcp_inner.gui_session = true;
        let mcp_watch_signals = mcp_inner.mcp_watch_signals.clone();
        let mcp_app_context = Arc::new(Mutex::new(mcp_inner));

        Self {
            messages: Vec::new(),
            messages_secondary: Vec::new(),
            playback: PlaybackEngine::new(Vec::new()),
            message_list: MessageListWindow::new(),
            message_list_secondary: MessageListWindow::new_secondary_panel(),
            charts: MultiSignalGraph::new(),
            hardware_manager: HardwareManagerWindow::new(),
            live_message_window: LiveMessageWindow::new(),
            message_sender: MessageSenderWindow::new(),
            initial_data_populated: false,
            seek_triggered_ui_update: false,
            // Phase 6 components
            message_stats: MessageStatsWindow::new(),
            pattern_analyzer: PatternAnalyzerWindow::new(),
            shortcut_manager: ShortcutManager::new(),
            export_dialog: ExportDialog::new(),
            about_dialog: AboutDialog::new(),
            // Bit visualizer
            bit_visualizer: BitVisualizerWindow::new(),
            // Log window
            log_window: LogWindow::new(),
            cluster_file: ClusterFile::new(),
            signal_decoder: SignalDecoder::new(),
            file_loaded: false,
            file_secondary_loaded: false,
            cluster_loaded: false,
            show_file_open_pending: false,
            show_secondary_log_open_pending: false,
            show_cluster_open_pending: false,
            show_save_savestate_pending: false,
            show_load_savestate_pending: false,
            status_message: None,
            pending_signal_loads: std::collections::HashMap::new(),
            // Window visibility from settings
            show_messages: settings.show_messages,
            show_messages_secondary: settings.show_messages_secondary,
            show_charts: settings.show_charts,
            show_hardware_manager: settings.show_hardware_manager,
            show_live_messages: settings.show_live_messages,
            show_message_sender: settings.show_message_sender,
            // Phase 6 window visibility
            show_message_stats: settings.show_message_stats,
            show_pattern_analyzer: settings.show_pattern_analyzer,
            show_shortcuts: settings.show_shortcuts,
            // Bit visualizer visibility
            show_bit_visualizer: settings.show_bit_visualizer,
            // Log window
            show_log: settings.show_log,
            // Recently opened files
            recent_log_files: settings.recent_log_files,
            recent_cluster_files: settings.recent_cluster_files,
            recent_savestates: settings.recent_savestates,
            pending_savestate: None,
            pending_layout_apply: None,
            // CAN hardware manager
            flexray_collection: FlexRayManagerCollection::new(),
            // Plugins
            plugin_registry: PluginRegistry::new(),
            plugin_send_queue: Vec::new(),
            plugin_message_buffer: Vec::new(),
            // Async loading
            loading: false,
            loading_progress: 0.0,
            loading_total: 0,
            loading_receiver: None,
            analysis_receiver: None,
            embedded_mcp: EmbeddedMcpPanel::new(
                settings.mcp_embedded_port,
                settings.mcp_embedded_http_json,
            ),
            mcp_app_context,
            mcp_watch_signals,
            mcp_signal_add_buffer: String::new(),
            show_mcp_signals: settings.show_mcp_signals,
        }
    }

    /// Refresh the snapshot used by the embedded MCP server (current CAN log + DBC).
    fn sync_mcp_app_context(&self) {
        let mut g = self.mcp_app_context.lock().unwrap();
        g.log_path = if self.file_loaded {
            self.recent_log_files.first().cloned()
        } else {
            None
        };
        g.messages.clone_from(&self.messages);
        g.cluster_path = if self.cluster_loaded {
            self.recent_cluster_files.first().cloned()
        } else {
            None
        };
        g.dbc = if self.cluster_loaded {
            Some(self.cluster_file.clone())
        } else {
            None
        };

        let norm = match (
            self.playback.start_time(),
            self.playback.end_time(),
            self.playback.current_time(),
        ) {
            (Some(st), Some(et), Some(ct)) => {
                let total_ms = (et - st).num_milliseconds() as f64;
                if total_ms > 0.0 {
                    Some(((ct - st).num_milliseconds() as f64 / total_ms).clamp(0.0, 1.0))
                } else {
                    Some(0.0)
                }
            }
            _ => None,
        };
        g.playback_snapshot = McpPlaybackSnapshot {
            current_time_rfc3339: self.playback.current_time().map(|t| t.to_rfc3339()),
            position_index: self.playback.position(),
            total_messages: self.playback.total_messages(),
            start_time_rfc3339: self.playback.start_time().map(|t| t.to_rfc3339()),
            end_time_rfc3339: self.playback.end_time().map(|t| t.to_rfc3339()),
            is_playing: self.playback.is_playing(),
            normalized_position: norm,
        };
    }

    fn drain_mcp_playback_commands(&mut self) {
        let cmds: Vec<McpPlaybackCommand> = {
            let g = self.mcp_app_context.lock().unwrap();
            let mut q = g.playback_commands.lock().unwrap();
            std::mem::take(&mut *q)
        };
        for c in cmds {
            match c {
                McpPlaybackCommand::SeekTime(t) => {
                    self.playback.seek_to_time(Some(t));
                    self.seek_triggered_ui_update = true;
                }
                McpPlaybackCommand::SeekNormalized(n) => {
                    let n = n.clamp(0.0, 1.0);
                    if let (Some(st), Some(et)) =
                        (self.playback.start_time(), self.playback.end_time())
                    {
                        let dur_ms = (et - st).num_milliseconds();
                        let target = if dur_ms <= 0 {
                            st
                        } else {
                            st + chrono::Duration::milliseconds((dur_ms as f64 * n) as i64)
                        };
                        self.playback.seek_to_time(Some(target));
                        self.seek_triggered_ui_update = true;
                    }
                }
                McpPlaybackCommand::SeekIndex(i) => {
                    self.playback.seek_to_position(i);
                    self.seek_triggered_ui_update = true;
                }
                McpPlaybackCommand::StepForward(n) => {
                    for _ in 0..n {
                        self.playback.step_forward();
                    }
                    self.seek_triggered_ui_update = true;
                }
                McpPlaybackCommand::StepBack(n) => {
                    for _ in 0..n {
                        self.playback.step_back();
                    }
                    self.seek_triggered_ui_update = true;
                }
                McpPlaybackCommand::Pause => {
                    self.playback.pause();
                }
                McpPlaybackCommand::Play => {
                    self.playback.play();
                }
            }
        }
    }

    fn save_settings(&self) {
        let settings = AppSettings {
            show_messages: self.show_messages,
            show_messages_secondary: self.show_messages_secondary,
            show_charts: self.show_charts,
            show_hardware_manager: self.show_hardware_manager,
            show_live_messages: self.show_live_messages,
            show_message_sender: self.show_message_sender,
            show_message_stats: self.show_message_stats,
            show_pattern_analyzer: self.show_pattern_analyzer,
            show_shortcuts: self.show_shortcuts,
            show_bit_visualizer: self.show_bit_visualizer,
            show_log: self.show_log,
            recent_log_files: self.recent_log_files.clone(),
            recent_cluster_files: self.recent_cluster_files.clone(),
            recent_savestates: self.recent_savestates.clone(),
            mcp_embedded_port: self.embedded_mcp.port as u16,
            mcp_embedded_http_json: self.embedded_mcp.http_json_transport,
            show_mcp_signals: self.show_mcp_signals,
        };
        settings.save();
    }

    fn add_recent_log_file(&mut self, path: &str) {
        let path = std::path::Path::new(path)
            .canonicalize()
            .ok()
            .and_then(|p| p.into_os_string().into_string().ok())
            .unwrap_or_else(|| path.to_string());
        self.recent_log_files.retain(|p| p != &path);
        self.recent_log_files.insert(0, path);
        if self.recent_log_files.len() > MAX_RECENT_FILES {
            self.recent_log_files.truncate(MAX_RECENT_FILES);
        }
        self.save_settings();
    }

    fn add_recent_cluster_file(&mut self, path: &str) {
        let path = std::path::Path::new(path)
            .canonicalize()
            .ok()
            .and_then(|p| p.into_os_string().into_string().ok())
            .unwrap_or_else(|| path.to_string());
        self.recent_cluster_files.retain(|p| p != &path);
        self.recent_cluster_files.insert(0, path);
        if self.recent_cluster_files.len() > MAX_RECENT_FILES {
            self.recent_cluster_files.truncate(MAX_RECENT_FILES);
        }
        self.save_settings();
    }

    fn load_file(&mut self, path: &str) {
        // Clear previous state before streaming load
        self.messages.clear();
        self.messages_secondary.clear();
        self.playback = PlaybackEngine::new(Vec::new());
        self.message_list.set_messages(Vec::new());
        self.message_list_secondary.clear();
        self.file_loaded = false;
        self.file_secondary_loaded = false;
        self.sync_mcp_app_context();
        self.pending_signal_loads.clear();
        self.charts.clear_data();
        self.charts.clear_time_range();
        self.charts.clear_secondary_series();
        self.charts.set_secondary_log_loaded(false);
        self.message_stats.clear();
        self.pattern_analyzer.clear();

        // Start async streaming load
        self.loading = true;
        self.loading_progress = 0.0;
        self.loading_total = 0;
        self.status_message = Some(format!("Loading {}...", path));

        let path = path.to_string();
        let (tx, rx) = channel();
        self.loading_receiver = Some(rx);

        std::thread::spawn(move || {
            let tx_inner = std::sync::Arc::new(tx);
            let tx_chunk = tx_inner.clone();
            let tx_progress = tx_inner.clone();
            let tx_complete = tx_inner.clone();
            let kind = LoadingKind::Primary;

            let chunk_cb: dermo::input::ChunkCallback = Box::new(move |msgs| {
                let _ = tx_chunk.send(LoadingUpdate::Chunk(kind, msgs));
            });
            let progress_cb: Option<dermo::input::ProgressCallback> = Some(Box::new(move |current, total| {
                let _ = tx_progress.send(LoadingUpdate::Progress(kind, current, total));
            }));

            match dermo::input::load_file_streaming(&path, chunk_cb, progress_cb) {
                Ok(()) => {
                    let _ = tx_complete.send(LoadingUpdate::Complete(kind, path));
                }
                Err(e) => {
                    let _ = tx_complete.send(LoadingUpdate::Error(e.to_string()));
                }
            }
        });
    }

    fn load_secondary_file(&mut self, path: &str) {
        if self.loading {
            self.status_message = Some("Finish the current file load before loading a secondary log.".to_string());
            return;
        }
        self.messages_secondary.clear();
        self.message_list_secondary.clear();
        self.file_secondary_loaded = false;
        self.charts.clear_secondary_series();
        self.pending_signal_loads.retain(|k, _| !k.ends_with("~B"));

        self.loading = true;
        self.loading_progress = 0.0;
        self.loading_total = 0;
        self.status_message = Some(format!("Loading secondary {}...", path));

        let path = path.to_string();
        let (tx, rx) = channel();
        self.loading_receiver = Some(rx);

        std::thread::spawn(move || {
            let tx_inner = std::sync::Arc::new(tx);
            let tx_chunk = tx_inner.clone();
            let tx_progress = tx_inner.clone();
            let tx_complete = tx_inner.clone();
            let kind = LoadingKind::Secondary;

            let chunk_cb: dermo::input::ChunkCallback = Box::new(move |msgs| {
                let _ = tx_chunk.send(LoadingUpdate::Chunk(kind, msgs));
            });
            let progress_cb: Option<dermo::input::ProgressCallback> = Some(Box::new(move |current, total| {
                let _ = tx_progress.send(LoadingUpdate::Progress(kind, current, total));
            }));

            match dermo::input::load_file_streaming(&path, chunk_cb, progress_cb) {
                Ok(()) => {
                    let _ = tx_complete.send(LoadingUpdate::Complete(kind, path));
                }
                Err(e) => {
                    let _ = tx_complete.send(LoadingUpdate::Error(e.to_string()));
                }
            }
        });
    }

    /// Process loading updates from background thread
    fn process_loading(&mut self) {
        // Take the receiver to avoid borrow issues
        let receiver = match self.loading_receiver.take() {
            Some(r) => r,
            None => return,
        };

        // Non-blocking check for updates
        let mut done = false;
        let mut should_restore = true;

        while let Ok(update) = receiver.try_recv() {
            match update {
                LoadingUpdate::Progress(kind, current, total) => {
                    self.loading_progress = if total > 0 {
                        (current as f32 / total as f32) * 100.0
                    } else {
                        0.0
                    };
                    self.loading_total = total;
                    let mb_current = current as f32 / 1_000_000.0;
                    let mb_total = total as f32 / 1_000_000.0;
                    let prefix = match kind {
                        LoadingKind::Primary => "Loading",
                        LoadingKind::Secondary => "Loading secondary",
                    };
                    self.status_message = Some(format!(
                        "{}... {:.0}% ({:.1}/{:.1} MB)",
                        prefix, self.loading_progress, mb_current, mb_total
                    ));
                }
                LoadingUpdate::Chunk(kind, msgs) => {
                    self.apply_chunk(kind, &msgs);
                }
                LoadingUpdate::Complete(kind, path) => {
                    self.finish_streaming_load(kind, &path);
                    if kind == LoadingKind::Primary {
                        if let Some(savestate) = self.pending_savestate.take() {
                            self.apply_savestate(&savestate);
                        }
                    }
                    self.loading = false;
                    done = true;
                    should_restore = false;
                }
                LoadingUpdate::Error(e) => {
                    self.status_message = Some(format!("Failed to load file: {}", e));
                    self.loading = false;
                    done = true;
                    should_restore = false;
                }
            }
            if done {
                break;
            }
        }

        // Restore receiver if not done
        if should_restore {
            self.loading_receiver = Some(receiver);
        }
    }

    /// Apply a chunk of messages from streaming load - UI updates immediately
    fn apply_chunk(&mut self, kind: LoadingKind, msgs: &[FrMessage]) {
        match kind {
            LoadingKind::Primary => {
                let is_first = self.messages.is_empty();

                self.messages.extend_from_slice(msgs);
                self.playback.append_messages(msgs);
                self.message_list.append_messages(msgs);

                if is_first {
                    self.file_loaded = true;
                    self.initial_data_populated = false;
                    if let (Some(first), Some(last)) = (msgs.first(), msgs.last()) {
                        self.charts.set_data_time_range(first.timestamp, last.timestamp);
                    }
                    self.charts.clear_data();
                    if self.cluster_loaded {
                        for key in self.charts.charted_signals() {
                            self.pending_signal_loads.insert(key.to_string(), 0);
                        }
                    }
                } else if let (Some(first), Some(last)) = (self.messages.first(), self.messages.last()) {
                    self.charts.set_data_time_range(first.timestamp, last.timestamp);
                }
                self.sync_mcp_app_context();
            }
            LoadingKind::Secondary => {
                let is_first = self.messages_secondary.is_empty();
                self.messages_secondary.extend_from_slice(msgs);
                self.message_list_secondary.append_messages(msgs);
                if is_first {
                    self.file_secondary_loaded = true;
                    self.charts.set_secondary_log_loaded(true);
                    self.charts.clear_secondary_data_only();
                    if self.cluster_loaded {
                        for key in self.charts.charted_signals() {
                            if key.ends_with("~B") {
                                self.pending_signal_loads.insert(key.to_string(), 0);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Finish streaming load (all chunks received)
    fn finish_streaming_load(&mut self, kind: LoadingKind, path: &str) {
        self.add_recent_log_file(path);
        match kind {
            LoadingKind::Primary => {
                let msg_count = self.messages.len();

                let messages = self.messages.clone();
                let (tx, rx) = channel();
                self.analysis_receiver = Some(rx);
                std::thread::spawn(move || {
                    let mut stats = MessageStatistics::new();
                    stats.analyze(&messages);
                    let mut analyzer = PatternAnalyzer::new();
                    analyzer.analyze(&messages);
                    let _ = tx.send((stats, analyzer));
                });

                self.status_message = Some(format!("Loaded {} messages", msg_count));
                info!("Loaded {} messages", msg_count);
                self.sync_mcp_app_context();
            }
            LoadingKind::Secondary => {
                let msg_count = self.messages_secondary.len();
                self.charts.set_secondary_log_loaded(true);
                self.status_message = Some(format!(
                    "Secondary log: {} messages (use chart +B to plot; adjust Offset B to align)",
                    msg_count
                ));
                info!("Loaded {} secondary messages", msg_count);
                // Refresh Messages (B) Live rows (same as after a timeline scrub) when primary is paused
                if self.file_loaded {
                    self.seek_triggered_ui_update = true;
                }
            }
        }
    }

    /// Process background analysis results (stats + pattern analyzer)
    fn process_analysis_results(&mut self) {
        let receiver = match self.analysis_receiver.take() {
            Some(r) => r,
            None => return,
        };
        if let Ok((stats, analyzer)) = receiver.try_recv() {
            self.message_stats.set_stats(stats);
            self.pattern_analyzer.set_analyzer(analyzer);
        } else {
            self.analysis_receiver = Some(receiver);
        }
    }

    /// Unload the currently loaded file
    fn unload_file(&mut self) {
        self.messages.clear();
        self.messages_secondary.clear();
        self.playback = PlaybackEngine::new(Vec::new());
        self.message_list.set_messages(Vec::new());
        self.message_list_secondary.clear();
        self.file_loaded = false;
        self.file_secondary_loaded = false;
        self.initial_data_populated = false;

        // Clear chart data and timeline
        self.charts.clear_data();
        self.charts.clear_time_range();
        self.charts.clear_secondary_series();
        self.charts.set_secondary_log_loaded(false);

        // Clear message stats and pattern analyzer
        self.message_stats.clear();
        self.pattern_analyzer.clear();

        self.status_message = Some("File unloaded".to_string());
        self.sync_mcp_app_context();
    }

    fn unload_secondary_file(&mut self) {
        self.messages_secondary.clear();
        self.message_list_secondary.clear();
        self.file_secondary_loaded = false;
        self.pending_signal_loads.retain(|k, _| !k.ends_with("~B"));
        self.charts.clear_secondary_series();
        self.charts.set_secondary_log_loaded(false);
        self.status_message = Some("Secondary recording unloaded".to_string());
    }

    /// Pre-populate chart with all decoded signal data from loaded messages
    fn populate_chart_data(&mut self) {
        let charted: Vec<String> = self.charts.charted_signals().iter().map(|s| s.to_string()).collect();
        if charted.is_empty() {
            return;
        }

        for msg in &self.messages {
            let signals = self.signal_decoder.decode_message(&msg);
            for signal in &signals {
                let key = format!("{}@bus{}", signal.name, msg.bus);
                if charted.contains(&key) {
                    self.charts.add_point(&key, signal.physical_value, signal.raw_integer, msg.timestamp);
                }
            }
        }
        if self.file_secondary_loaded {
            for msg in &self.messages_secondary {
                let signals = self.signal_decoder.decode_message(&msg);
                for signal in &signals {
                    let key = format!("{}@bus{}~B", signal.name, msg.bus);
                    if charted.contains(&key) {
                        self.charts.add_point(&key, signal.physical_value, signal.raw_integer, msg.timestamp);
                    }
                }
            }
        }
    }

    /// Populate chart data for a specific signal (bus-aware key: `name@busN` or `name@busN~B`)
    fn populate_chart_data_for_signal(&mut self, signal_key: &str) {
        let Some((_signal_name, _bus, from_secondary)) = parse_signal_chart_key(signal_key) else {
            return;
        };
        if !self.cluster_loaded {
            return;
        }
        if from_secondary {
            if !self.file_secondary_loaded {
                return;
            }
        } else if !self.file_loaded {
            return;
        }

        self.pending_signal_loads.insert(signal_key.to_string(), 0);
    }

    // Process a batch of pending signal data loading (call this each frame)
    fn process_pending_signal_loads(&mut self) {
        const BATCH_SIZE: usize = 10000; // Process up to 10k messages per frame per signal

        let mut completed = Vec::new();

        for (signal_key, start_idx) in self.pending_signal_loads.iter_mut() {
            let Some((signal_name, bus, from_secondary)) = parse_signal_chart_key(signal_key) else {
                continue;
            };
            let msgs: &[FrMessage] = if from_secondary {
                &self.messages_secondary
            } else {
                &self.messages
            };
            if msgs.is_empty() {
                continue;
            }

            let end_idx = (*start_idx + BATCH_SIZE).min(msgs.len());

            for msg_idx in *start_idx..end_idx {
                if let Some(msg) = msgs.get(msg_idx) {
                    if msg.bus == bus {
                        let signals = self.signal_decoder.decode_message(&msg);
                        for signal in &signals {
                            if signal.name == signal_name {
                                self.charts.add_point(signal_key, signal.physical_value, signal.raw_integer, msg.timestamp);
                            }
                        }
                    }
                }
            }

            *start_idx = end_idx;

            if end_idx >= msgs.len() {
                completed.push(signal_key.clone());
            }
        }

        // Remove completed loads
        for key in completed {
            self.pending_signal_loads.remove(&key);
        }
    }

    fn load_dbc(&mut self, path: &str) {
        match ClusterFile::load(path) {
            Ok(dbc) => {
                self.add_recent_cluster_file(path);
                self.signal_decoder.set_dbc(dbc.clone());
                self.cluster_file = dbc.clone();
                self.message_list.set_dbc(dbc.clone());
                self.message_list_secondary.set_dbc(dbc.clone());
                self.cluster_loaded = true;

                // Populate available signals for charts
                let mut signals = Vec::new();
                for msg in &dbc.messages {
                    for sig in &msg.signals {
                        signals.push(SignalInfo {
                            name: sig.name.clone(),
                            msg_id: msg.id,
                            bus: 0,  // TODO: support per-bus DBC definitions in the future
                            msg_name: msg.name.clone(),
                            unit: sig.unit.clone().unwrap_or_default(),
                        });
                    }
                }
                self.charts.set_available_signals(signals);

                // Pre-populate chart with all data if log file(s) already loaded
                if self.file_loaded || self.file_secondary_loaded {
                    self.populate_chart_data();
                }

                self.status_message = Some(format!("Loaded cluster: {} frames defined", self.cluster_file.messages.len()));
                info!("Loaded cluster with {} frames", self.cluster_file.messages.len());
                self.sync_mcp_app_context();
            }
            Err(e) => {
                self.status_message = Some(format!("Failed to load cluster: {}", e));
                error!("Failed to load cluster: {}", e);
            }
        }
    }

    fn process_file_dialogs(&mut self) {
        // Handle file open dialog
        if self.show_file_open_pending {
            if let Some(path) = FileDialogs::open_log_file() {
                self.load_file(path.to_str().unwrap_or(""));
            }
            self.show_file_open_pending = false;
        }

        if self.show_secondary_log_open_pending {
            if let Some(path) = FileDialogs::open_log_file() {
                self.load_secondary_file(path.to_str().unwrap_or(""));
            }
            self.show_secondary_log_open_pending = false;
        }

        // Handle cluster open dialog
        if self.show_cluster_open_pending {
            if let Some(path) = FileDialogs::open_cluster_file() {
                self.load_dbc(path.to_str().unwrap_or(""));
            }
            self.show_cluster_open_pending = false;
        }

        // Handle load savestate dialog
        if self.show_load_savestate_pending {
            if let Some(path) = FileDialogs::open_savestate_file() {
                self.load_savestate(path.to_str().unwrap_or(""));
            }
            self.show_load_savestate_pending = false;
        }
    }

    fn process_savestate_save(&mut self, imgui: &mut imgui::Context) {
        if !self.show_save_savestate_pending {
            return;
        }
        self.show_save_savestate_pending = false;
        if let Some(path) = FileDialogs::save_savestate_file() {
            let mut layout_ini = String::new();
            imgui.save_ini_settings(&mut layout_ini);

            let log_path = if self.file_loaded {
                self.recent_log_files.first().cloned()
            } else {
                None
            };
            let dbc_path = if self.cluster_loaded {
                self.recent_cluster_files.first().cloned()
            } else {
                None
            };

            let playback_pos = self.playback.current_time().and_then(|ct| {
                let messages = &self.messages;
                if messages.is_empty() {
                    return None;
                }
                let (first, last) = (messages.first()?, messages.last()?);
                let total = (last.timestamp - first.timestamp).num_milliseconds() as f64;
                if total <= 0.0 {
                    return None;
                }
                let elapsed = (ct - first.timestamp).num_milliseconds() as f64;
                Some((elapsed / total) as f32)
            });

            let savestate = Savestate {
                log_file_path: log_path,
                cluster_file_path: dbc_path,
                chart_signals: self.charts.get_charted_signals(),
                mcp_watch_signals: self
                    .mcp_watch_signals
                    .lock()
                    .map(|w| w.clone())
                    .unwrap_or_default(),
                bit_visualizer_quadrants: self.bit_visualizer.get_quadrant_selections(),
                playback_position: playback_pos,
                show_messages: self.show_messages,
                show_charts: self.show_charts,
                show_bit_visualizer: self.show_bit_visualizer,
                show_hardware_manager: self.show_hardware_manager,
                show_live_messages: self.show_live_messages,
                show_message_sender: self.show_message_sender,
                show_message_stats: self.show_message_stats,
                show_pattern_analyzer: self.show_pattern_analyzer,
                show_log: self.show_log,
                layout_ini,
            };

            if let Ok(json) = serde_json::to_string_pretty(&savestate) {
                if fs::write(&path, json).is_ok() {
                    self.add_recent_savestate(path.to_str().unwrap_or(""));
                    self.status_message = Some("Savestate saved".to_string());
                } else {
                    self.status_message = Some("Failed to write savestate".to_string());
                }
            } else {
                self.status_message = Some("Failed to serialize savestate".to_string());
            }
        }
    }

    fn add_recent_savestate(&mut self, path: &str) {
        let path = std::path::Path::new(path)
            .canonicalize()
            .ok()
            .and_then(|p| p.into_os_string().into_string().ok())
            .unwrap_or_else(|| path.to_string());
        self.recent_savestates.retain(|p| p != &path);
        self.recent_savestates.insert(0, path);
        if self.recent_savestates.len() > MAX_RECENT_FILES {
            self.recent_savestates.truncate(MAX_RECENT_FILES);
        }
        self.save_settings();
    }

    fn load_savestate(&mut self, path: &str) {
        let contents = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => {
                self.status_message = Some("Failed to read savestate file".to_string());
                return;
            }
        };
        let savestate: Savestate = match serde_json::from_str(&contents) {
            Ok(s) => s,
            Err(_) => {
                self.status_message = Some("Invalid savestate format".to_string());
                return;
            }
        };

        self.add_recent_savestate(path);

        // Load DBC first (needed for chart signals)
        if let Some(ref dbc_path) = savestate.cluster_file_path {
            if std::path::Path::new(dbc_path).exists() {
                self.load_dbc(dbc_path);
            }
        }

        // Load CAN file if present (async)
        if let Some(ref log_path) = savestate.log_file_path {
            if std::path::Path::new(log_path).exists() {
                let path = log_path.clone();
                self.pending_savestate = Some(savestate);
                self.load_file(&path);
                return;
            }
        }

        // No CAN file or path missing - apply savestate immediately
        self.apply_savestate(&savestate);
    }

    fn apply_savestate(&mut self, savestate: &Savestate) {
        // Window visibility
        self.show_messages = savestate.show_messages;
        self.show_charts = savestate.show_charts;
        self.show_bit_visualizer = savestate.show_bit_visualizer;
        self.show_hardware_manager = savestate.show_hardware_manager;
        self.show_live_messages = savestate.show_live_messages;
        self.show_message_sender = savestate.show_message_sender;
        self.show_message_stats = savestate.show_message_stats;
        self.show_pattern_analyzer = savestate.show_pattern_analyzer;
        self.show_log = savestate.show_log;

        // Chart signals (requires DBC to be loaded)
        if self.cluster_loaded {
            self.charts.restore_signals(&savestate.chart_signals);
            if self.file_loaded {
                self.populate_chart_data();
            }
        }

        if let Ok(mut w) = self.mcp_watch_signals.lock() {
            *w = savestate.mcp_watch_signals.clone();
        }

        // Bit visualizer quadrants
        self.bit_visualizer.set_quadrant_selections(&savestate.bit_visualizer_quadrants);

        // Playback position
        if let (Some(pos), Some(first), Some(last)) = (
            savestate.playback_position,
            self.messages.first(),
            self.messages.last(),
        ) {
            let total_ms = (last.timestamp - first.timestamp).num_milliseconds() as f64;
            let offset_ms = (pos as f64 * total_ms) as i64;
            let target = first.timestamp + chrono::Duration::milliseconds(offset_ms);
            self.playback.seek_to_time(Some(target));
        }

        // Layout - apply next frame (needs imgui)
        if !savestate.layout_ini.is_empty() {
            self.pending_layout_apply = Some(savestate.layout_ini.clone());
        }

        self.status_message = Some("Savestate loaded".to_string());
    }

    fn update_graphs(&mut self) {
        if !self.file_loaded {
            return;
        }

        // Update when playing, on initial population, or after a seek (e.g. timeline scrub while paused)
        let is_initial_pop = !self.initial_data_populated && self.playback.current_time().is_some();
        let seek_triggered = self.seek_triggered_ui_update;
        if !self.playback.is_playing() && !is_initial_pop && !seek_triggered {
            return;
        }
        if seek_triggered {
            self.seek_triggered_ui_update = false;
        }

        if let Some(current_time) = self.playback.current_time() {
            let window_msgs = self.playback.get_window(
                chrono::Duration::milliseconds(100),
                chrono::Duration::seconds(0),
            );

            // Update message list (live mode)
            for msg in window_msgs {
                self.message_list.update_message(msg);
            }

            // Secondary log: map primary playhead to secondary raw time.
            //
            // `current_time - align` only works when both CSVs share the same absolute clock. Most dual logs
            // use different session times; we use **relative** sync: same offset from each file's first
            // timestamp (parallel playback). Chart "Offset B" still shifts how B is drawn on the chart;
            // the list follows the same logical moment in recording B as in A.
            if self.file_secondary_loaded && !self.messages_secondary.is_empty() {
                let secondary_center = match (
                    self.messages.first(),
                    self.messages_secondary.first(),
                    self.messages_secondary.last(),
                ) {
                    (Some(pm), Some(sm0), Some(sm_last)) => {
                        let mut t = sm0.timestamp + (current_time - pm.timestamp);
                        if t < sm0.timestamp {
                            t = sm0.timestamp;
                        }
                        if t > sm_last.timestamp {
                            t = sm_last.timestamp;
                        }
                        t
                    }
                    _ => {
                        let align_ms = (self.charts.secondary_alignment_offset_secs * 1000.0).round() as i64;
                        current_time - chrono::Duration::milliseconds(align_ms)
                    }
                };
                // Slightly wider than primary (100ms) — sparse buses can have no frames in 100ms on B
                let secondary_window = messages_in_time_window(
                    &self.messages_secondary,
                    secondary_center,
                    chrono::Duration::milliseconds(250),
                    chrono::Duration::seconds(0),
                );
                for msg in secondary_window {
                    self.message_list_secondary.update_message(msg);
                }
            }
        }

        // Mark initial population as done
        if !self.playback.is_playing() {
            self.initial_data_populated = true;
        }
    }
}

fn main() {
    dermo::config_paths::migrate_config_from_legacy();
    // Initialize logging: console (stderr), file, and in-app buffer
    dermo::logging::init();

    // Install panic hook to capture panics to log file
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic_info| {
        tracing::error!("PANIC: {}", panic_info);
        default_hook(panic_info);
    }));

    info!("DERMO v{} starting", env!("CARGO_PKG_VERSION"));

    // Create tokio runtime for async operations
    let rt = tokio::runtime::Runtime::new().expect("Failed to create Tokio runtime");

    // Create event loop
    let event_loop = EventLoop::new().expect("Failed to create EventLoop");

    // Load logo for window icon
    let window_icon = {
        let logo_bytes = include_bytes!("../assets/Dermologo.jpg");
        if let Ok(img) = image::load_from_memory(logo_bytes) {
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            winit::window::Icon::from_rgba(rgba.into_raw(), w, h).ok()
        } else {
            None
        }
    };

    let mut window_builder = WindowBuilder::new()
        .with_title("DERMO - Data Extraction and Real-Time Message Observer")
        .with_inner_size(winit::dpi::LogicalSize::new(1400.0, 900.0));
    if let Some(icon) = &window_icon {
        window_builder = window_builder.with_window_icon(Some(icon.clone()));
    }

    // Build the window and GL display using glutin-winit
    let (window, gl_config) = DisplayBuilder::new()
        .with_window_builder(Some(window_builder))
        .build(&event_loop, glutin::config::ConfigTemplateBuilder::new()
            .prefer_hardware_accelerated(Some(true)), |mut iter| {
            iter.next().unwrap()
        })
        .expect("Failed to create window and display");

    let window = window.expect("Failed to create window");
    let gl_display = gl_config.display();

    // macOS: Pre-decode logo to RGBA for Dock icon (set in event loop when NSApplication is ready).
    // 256px canvas with squircle mask.
    #[cfg(target_os = "macos")]
    let macos_dock_icon_rgba: Option<(Vec<u8>, u32, u32)> = {
        image::load_from_memory(include_bytes!("../assets/Dermologo.jpg"))
            .ok()
            .map(|img| {
                const SIZE: u32 = 256;
                let scaled = img.thumbnail(SIZE, SIZE).to_rgba8();
                let (sw, sh) = scaled.dimensions();
                let ox = (SIZE - sw) / 2;
                let oy = (SIZE - sh) / 2;
                let mut buf = vec![0u8; (SIZE * SIZE * 4) as usize];
                for y in 0..sh {
                    for x in 0..sw {
                        let src = ((y * sw + x) * 4) as usize;
                        let dst = (((oy + y) * SIZE + (ox + x)) * 4) as usize;
                        buf[dst..dst + 4].copy_from_slice(&scaled.as_raw()[src..src + 4]);
                    }
                }
                // iOS/macOS squircle: superellipse |x/a|^5 + |y/b|^5 <= 1 (n=5)
                // Transparent corners so Dock shows only the squircle shape
                let half = SIZE as f32 / 2.0;
                for y in 0..SIZE {
                    for x in 0..SIZE {
                        let xf = (x as f32 + 0.5 - half) / half;
                        let yf = (y as f32 + 0.5 - half) / half;
                        let v = xf.abs().powi(5) + yf.abs().powi(5);
                        if v > 1.0 {
                            let i = (y * SIZE + x) as usize * 4;
                            buf[i + 3] = 0;
                        }
                    }
                }
                (buf, SIZE, SIZE)
            })
    };
    #[cfg(not(target_os = "macos"))]
    let macos_dock_icon_rgba: Option<(Vec<u8>, u32, u32)> = None;

    // Create the context using the proper API
    let context = unsafe {
        gl_display.create_context(
            &gl_config,
            &glutin::context::ContextAttributesBuilder::new()
                .build(Some(window.raw_window_handle())),
        )
    }.expect("Failed to create GL context");

    // Create surface and make context current
    let attrs = window.build_surface_attributes(
        glutin::surface::SurfaceAttributesBuilder::<glutin::surface::WindowSurface>::new()
    );

    let surface = unsafe {
        gl_display.create_window_surface(&gl_config, &attrs)
    }.expect("Failed to create surface");

    let context = context.make_current(&surface).expect("Failed to make context current");

    // Create glow context for renderer
    let gl = unsafe {
        glow::Context::from_loader_function(|ptr| {
            gl_display.get_proc_address(&std::ffi::CString::new(ptr).unwrap()) as *const _
        })
    };

    // Set up imgui
    let mut imgui = Context::create();

    // Disable ImGui debug log window
    imgui.set_log_filename(None::<std::path::PathBuf>);

    // Re-enable ini file for saving window positions
    let ini_path = dermo::config_paths::layout_path()
        .unwrap_or_else(|| std::path::PathBuf::from(".").join("layout.ini"));

    if let Some(parent) = ini_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    // If no user layout exists, copy the default layout
    if !ini_path.exists() {
        // Try to find default_layout.ini next to the executable or in current dir
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|p| p.to_path_buf()));
        
        let default_layout_paths: Vec<std::path::PathBuf> = vec![
            exe_dir.map(|p| p.join("default_layout.ini")).unwrap_or_default(),
            std::path::PathBuf::from("default_layout.ini"),
        ];

        for default_path in default_layout_paths {
            if default_path.exists() {
                if let Ok(contents) = std::fs::read_to_string(&default_path) {
                    let _ = std::fs::write(&ini_path, contents);
                    break;
                }
            }
        }
    }

    imgui.set_ini_filename(Some(ini_path));

    // Disable debug log via FFI
    unsafe {
        // Get current context and set ShowDebugLog to false
        let ctx = imgui::sys::igGetCurrentContext();
        if !ctx.is_null() {
            // The DebugMetricsConfig.ShowDebugLog field controls the debug log window
            (*ctx).DebugMetricsConfig.ShowDebugLog = false;
        }
    }

    // Enable docking
    imgui.io_mut().config_flags |= imgui::ConfigFlags::DOCKING_ENABLE;

    // Configure fonts
    let mut hidpi_factor = window.scale_factor();
    let font_size = (14.0 * hidpi_factor) as f32;
    // Merged ∞ is rasterized larger so it matches Proggy’s default cap height (Noto’s ∞ is visually small at 1:1).
    let infinity_merge_size = font_size * 1.55;
    imgui.fonts().add_font(&[
        FontSource::DefaultFontData {
            config: Some(FontConfig {
                size_pixels: font_size,
                ..FontConfig::default()
            }),
        },
        FontSource::TtfData {
            data: NOTO_SANS_REGULAR,
            size_pixels: infinity_merge_size,
            config: Some(FontConfig {
                size_pixels: infinity_merge_size,
                glyph_ranges: FontGlyphRanges::from_slice(INFINITY_GLYPH_RANGE),
                ..FontConfig::default()
            }),
        },
    ]);
    imgui.io_mut().font_global_scale = (1.0 / hidpi_factor) as f32;

    // Set up platform and renderer
    let mut platform = WinitPlatform::init(&mut imgui);
    platform.attach_window(imgui.io_mut(), &window, HiDpiMode::Default);

    let mut renderer = imgui_glow_renderer::AutoRenderer::initialize(gl, &mut imgui)
        .expect("Failed to initialize renderer");

    // Create a second glow context for clearing (both reference the same GL context)
    let gl_clear = unsafe {
        glow::Context::from_loader_function(|ptr| {
            gl_display.get_proc_address(&std::ffi::CString::new(ptr).unwrap()) as *const _
        })
    };

    // Create app state
    let mut state = AppState::new();

    // Load logo texture for About dialog
    if let Ok(img) = image::load_from_memory(include_bytes!("../assets/Dermologo.jpg")) {
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        let gl_ctx = renderer.gl_context();
        let gl_texture = unsafe { gl_ctx.create_texture() }.expect("create logo texture");
        unsafe {
            gl_ctx.bind_texture(glow::TEXTURE_2D, Some(gl_texture));
            gl_ctx.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as _);
            gl_ctx.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as _);
            gl_ctx.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as _,
                w as _,
                h as _,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                Some(rgba.as_raw()),
            );
            gl_ctx.bind_texture(glow::TEXTURE_2D, None);
        }
        let tex_id = imgui::TextureId::new(gl_texture.0.get() as usize);
        state.about_dialog.set_logo(tex_id, w as f32, h as f32);
    }

    let mut last_frame_time = Instant::now();
    let mut last_settings_save = Instant::now();
    let mut modifiers = ModifiersState::empty();
    let mut held_keys: HashSet<PhysicalKey> = HashSet::new();
    let mut key_hold_start: HashMap<PhysicalKey, Instant> = HashMap::new();
    let mut last_zoom_time: Option<Instant> = None;
    #[cfg(target_os = "macos")]
    let mut macos_dock_icon_set = false;

    // Main loop
    event_loop.run(move |event, window_target| {
        match event {
            Event::NewEvents(_) => {
                let now = Instant::now();
                imgui.io_mut().update_delta_time(now - last_frame_time);
                last_frame_time = now;
            }
            Event::AboutToWait => {
                // macOS: Set Dock icon on first frame (NSApplication must be ready)
                #[cfg(target_os = "macos")]
                if !macos_dock_icon_set {
                    macos_dock_icon_set = true;
                    if let Some((ref rgba, w, h)) = macos_dock_icon_rgba {
                        if let Some(mtm) = objc2::MainThreadMarker::new() {
                            use objc2::AnyThread;
                            use objc2_app_kit::{
                                NSApplication, NSBitmapImageRep, NSDeviceRGBColorSpace, NSImage,
                            };
                            use objc2_foundation::NSSize;

                            let width = w as isize;
                            let height = h as isize;
                            let bytes_per_row = (w * 4) as isize;
                            let mut planes: *mut u8 = rgba.as_ptr() as *mut u8;
                            let image_rep = unsafe {
                                NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                                    NSBitmapImageRep::alloc(),
                                    &mut planes,
                                    width,
                                    height,
                                    8,
                                    4,
                                    true,
                                    false,
                                    NSDeviceRGBColorSpace,
                                    bytes_per_row,
                                    32,
                                )
                            };
                            if let Some(image_rep) = image_rep {
                                let app_icon = NSImage::initWithSize(
                                    NSImage::alloc(),
                                    NSSize::new(width as f64, height as f64),
                                );
                                app_icon.addRepresentation(&image_rep);
                                let app = NSApplication::sharedApplication(mtm);
                                unsafe { app.setApplicationIconImage(Some(&app_icon)); }
                                let dock_tile = app.dockTile();
                                unsafe { dock_tile.display(); }
                            }
                        }
                    }
                }

                // Process file dialogs
                state.process_file_dialogs();
                state.process_savestate_save(&mut imgui);

                // Apply pending layout from savestate load
                if let Some(layout) = state.pending_layout_apply.take() {
                    imgui.load_ini_settings(&layout);
                }

                // Process async loading
                state.process_loading();

                // Process background analysis results
                state.process_analysis_results();

                state.drain_mcp_playback_commands();

                // Update playback
                state.playback.update(std::time::Duration::from_millis(16));

                // Held-key scrubbing/zoom: step timeline or zoom while keys are held, with acceleration over 5s
                if !imgui.io().want_capture_keyboard && state.file_loaded {
                    let ctrl = modifiers.control_key();
                    let shift = modifiers.shift_key();
                    let alt = modifiers.alt_key();
                    let now = Instant::now();
                    let zoom_key_held = held_keys.iter().any(|k| {
                        state.shortcut_manager.action_for_key(*k, ctrl, shift, alt)
                            .map(|a| matches!(a, ShortcutAction::ZoomIn | ShortcutAction::ZoomOut))
                            .unwrap_or(false)
                    });
                    if !zoom_key_held {
                        last_zoom_time = None;
                    }
                    for key in &held_keys {
                        let hold_secs = key_hold_start.get(key)
                            .map(|t| (now - *t).as_secs_f32())
                            .unwrap_or(0.0);
                        // Scale from 1x at 0s to 10x at 5s (linear over 5 seconds)
                        let multiplier = 1.0 + (hold_secs / 5.0).min(1.0) * 9.0;
                        let steps = multiplier.round() as usize;

                        if let Some(action) = state.shortcut_manager.action_for_key(*key, ctrl, shift, alt) {
                            match action {
                                ShortcutAction::SeekForward => {
                                    for _ in 0..steps {
                                        state.playback.step_forward();
                                    }
                                    state.seek_triggered_ui_update = true;
                                }
                                ShortcutAction::SeekBackward => {
                                    for _ in 0..steps {
                                        state.playback.step_back();
                                    }
                                    state.seek_triggered_ui_update = true;
                                }
                                ShortcutAction::ZoomIn => {
                                    // Rate limit zoom: max 1 step every 120ms when held
                                    let allow = last_zoom_time
                                        .map(|t| now.duration_since(t).as_millis() >= 120)
                                        .unwrap_or(true);
                                    if allow {
                                        state.charts.zoom_in();
                                        last_zoom_time = Some(now);
                                    }
                                }
                                ShortcutAction::ZoomOut => {
                                    let allow = last_zoom_time
                                        .map(|t| now.duration_since(t).as_millis() >= 120)
                                        .unwrap_or(true);
                                    if allow {
                                        state.charts.zoom_out();
                                        last_zoom_time = Some(now);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }

                // Update graphs with decoded signals
                state.update_graphs();

                // Save settings periodically (every 30 seconds)
                if last_settings_save.elapsed().as_secs() >= 30 {
                    state.save_settings();
                    last_settings_save = Instant::now();
                }

                platform.prepare_frame(imgui.io_mut(), &window)
                    .expect("Failed to prepare frame");
                window.request_redraw();
            }
            Event::WindowEvent { event: WindowEvent::RedrawRequested, .. } => {
                let ui = imgui.new_frame();

                // Hide the Debug window by moving it off-screen and collapsing it
                unsafe {
                    use std::ffi::CString;
                    let debug_window_name = CString::new("Debug##Default").unwrap();

                    // Move the Debug window way off-screen
                    let off_screen_pos = imgui::sys::ImVec2 { x: -10000.0, y: -10000.0 };
                    imgui::sys::igSetWindowPos_Str(
                        debug_window_name.as_ptr(),
                        off_screen_pos,
                        imgui::sys::ImGuiCond_Always as imgui::sys::ImGuiCond
                    );

                    // Collapse it
                    imgui::sys::igSetWindowCollapsed_Str(
                        debug_window_name.as_ptr(),
                        true,
                        imgui::sys::ImGuiCond_Always as imgui::sys::ImGuiCond
                    );

                    // Also clear the debug log buffer
                    let ctx = imgui::sys::igGetCurrentContext();
                    if !ctx.is_null() {
                        (*ctx).DebugMetricsConfig.ShowDebugLog = false;
                        imgui::sys::ImGuiTextBuffer_clear(&mut (*ctx).DebugLogBuf);
                    }
                }

                // Menu bar
                ui.main_menu_bar(|| {
                    ui.menu("File", || {
                        if ui.menu_item("Open FlexRay Log...") {
                            state.show_file_open_pending = true;
                        }
                        if ui.menu_item("Open Secondary Log...") {
                            state.show_secondary_log_open_pending = true;
                        }
                        if state.file_secondary_loaded {
                            if ui.menu_item("Unload Secondary Log") {
                                state.unload_secondary_file();
                            }
                        }
                        if ui.menu_item("Load Cluster...") {
                            state.show_cluster_open_pending = true;
                        }
                        if ui.menu_item("Save Cluster...") {
                            if let Some(path) = FileDialogs::save_cluster_file() {
                                if let Some(path_str) = path.to_str() {
                                    match state.cluster_file.save(&path) {
                                        Ok(()) => {
                                            state.add_recent_cluster_file(path_str);
                                            state.status_message = Some(format!("Saved cluster to {}", path_str));
                                        }
                                        Err(e) => {
                                            state.status_message = Some(format!("Failed to save cluster: {}", e));
                                        }
                                    }
                                }
                            }
                        }
                        if ui.menu_item("Export to CSV...") {
                            state.export_dialog.show();
                        }
                        ui.separator();
                        if let Some(_menu) = ui.begin_menu("Recently opened") {
                            let has_recent = !state.recent_log_files.is_empty() || !state.recent_cluster_files.is_empty();
                            if !has_recent {
                                ui.text_disabled("No recent files");
                            } else {
                                for path in state.recent_log_files.clone() {
                                    let display = std::path::Path::new(&path)
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or(&path)
                                        .to_string();
                                    let label = format!("{}##can_{}", display, path);
                                    if std::path::Path::new(&path).exists() {
                                        if ui.menu_item(&label) {
                                            state.load_file(&path);
                                        }
                                    } else {
                                        ui.text_disabled(&format!("{} (missing)", display));
                                    }
                                }
                                if !state.recent_log_files.is_empty() && !state.recent_cluster_files.is_empty() {
                                    ui.separator();
                                }
                                for path in state.recent_cluster_files.clone() {
                                    let display = std::path::Path::new(&path)
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or(&path)
                                        .to_string();
                                    let label = format!("{}##dbc_{}", display, path);
                                    if std::path::Path::new(&path).exists() {
                                        if ui.menu_item(&label) {
                                            state.load_dbc(&path);
                                        }
                                    } else {
                                        ui.text_disabled(&format!("{} (missing)", display));
                                    }
                                }
                            }
                        }
                        ui.separator();
                        ui.separator();
                        if ui.menu_item("Save Savestate...") {
                            state.show_save_savestate_pending = true;
                        }
                        if ui.menu_item("Load Savestate...") {
                            state.show_load_savestate_pending = true;
                        }
                        if let Some(_menu) = ui.begin_menu("Recent Savestates") {
                            if state.recent_savestates.is_empty() {
                                ui.text_disabled("No recent savestates");
                            } else {
                                for path in state.recent_savestates.clone() {
                                    let display = std::path::Path::new(&path)
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or(&path)
                                        .to_string();
                                    let label = format!("{}##savestate_{}", display, path);
                                    if std::path::Path::new(&path).exists() {
                                        if ui.menu_item(&label) {
                                            state.load_savestate(&path);
                                        }
                                    } else {
                                        ui.text_disabled(&format!("{} (missing)", display));
                                    }
                                }
                            }
                        }
                        ui.separator();
                        if state.file_loaded {
                            if ui.menu_item("Unload") {
                                state.unload_file();
                            }
                            ui.separator();
                        }
                        if ui.menu_item("Exit") {
                            #[cfg(target_os = "windows")]
                            unsafe { FreeConsole(); }
                            window_target.exit();
                        }
                    });

                    ui.menu("Playback", || {
                        if ui.menu_item("Play") {
                            state.playback.play();
                        }
                        if ui.menu_item("Pause") {
                            state.playback.pause();
                        }
                        if ui.menu_item("Stop") {
                            state.playback.stop();
                        }
                        ui.separator();
                        ui.text(format!("Speed: {:.1}x", state.playback.speed()));
                    });

                    ui.menu("View", || {
                        let _tok = if state.show_messages { Some(ui.push_style_color(imgui::StyleColor::Text, [0.0, 1.0, 0.0, 1.0])) } else { None };
                        if ui.menu_item("Messages") {
                            state.show_messages = !state.show_messages;
                        }
                        drop(_tok);

                        if state.file_secondary_loaded {
                            let _tok = if state.show_messages_secondary {
                                Some(ui.push_style_color(imgui::StyleColor::Text, [0.0, 1.0, 0.0, 1.0]))
                            } else {
                                None
                            };
                            if ui.menu_item("Messages (B)") {
                                state.show_messages_secondary = !state.show_messages_secondary;
                            }
                            drop(_tok);
                        }

                        let _tok = if state.show_charts { Some(ui.push_style_color(imgui::StyleColor::Text, [0.0, 1.0, 0.0, 1.0])) } else { None };
                        if ui.menu_item("Charts") {
                            state.show_charts = !state.show_charts;
                        }
                        drop(_tok);

                        ui.separator();

                        // Hardware/Live Mode windows
                        let _tok = if state.show_hardware_manager { Some(ui.push_style_color(imgui::StyleColor::Text, [0.0, 1.0, 0.0, 1.0])) } else { None };
                        if ui.menu_item("Hardware Manager") {
                            state.show_hardware_manager = !state.show_hardware_manager;
                        }
                        drop(_tok);

                        let _tok = if state.show_live_messages { Some(ui.push_style_color(imgui::StyleColor::Text, [0.0, 1.0, 0.0, 1.0])) } else { None };
                        if ui.menu_item("Live Messages") {
                            state.show_live_messages = !state.show_live_messages;
                        }
                        drop(_tok);

                        let _tok = if state.show_message_sender { Some(ui.push_style_color(imgui::StyleColor::Text, [0.0, 1.0, 0.0, 1.0])) } else { None };
                        if ui.menu_item("Message Sender") {
                            state.show_message_sender = !state.show_message_sender;
                        }
                        drop(_tok);

                        ui.separator();

                        // Analysis windows
                        let _tok = if state.show_message_stats { Some(ui.push_style_color(imgui::StyleColor::Text, [0.0, 1.0, 0.0, 1.0])) } else { None };
                        if ui.menu_item("Message Statistics") {
                            state.show_message_stats = !state.show_message_stats;
                        }
                        drop(_tok);

                        let _tok = if state.show_pattern_analyzer { Some(ui.push_style_color(imgui::StyleColor::Text, [0.0, 1.0, 0.0, 1.0])) } else { None };
                        if ui.menu_item("Pattern Analyzer") {
                            state.show_pattern_analyzer = !state.show_pattern_analyzer;
                        }
                        drop(_tok);

                        ui.separator();

                        // Bit Visualizer
                        let _tok = if state.show_bit_visualizer { Some(ui.push_style_color(imgui::StyleColor::Text, [0.0, 1.0, 0.0, 1.0])) } else { None };
                        if ui.menu_item("Bit Visualizer") {
                            state.show_bit_visualizer = !state.show_bit_visualizer;
                        }
                        drop(_tok);

                        ui.separator();

                        // Log (console output)
                        let _tok = if state.show_log { Some(ui.push_style_color(imgui::StyleColor::Text, [0.0, 1.0, 0.0, 1.0])) } else { None };
                        if ui.menu_item("Log") {
                            state.show_log = !state.show_log;
                        }
                        drop(_tok);

                        let _tok = if state.show_mcp_signals {
                            Some(ui.push_style_color(imgui::StyleColor::Text, [0.0, 1.0, 0.0, 1.0]))
                        } else {
                            None
                        };
                        if ui.menu_item("MCP Signals") {
                            state.show_mcp_signals = !state.show_mcp_signals;
                            state.save_settings();
                        }
                        drop(_tok);
                    });

                    ui.menu("Plugins", || {
                        let plugin_items: Vec<(String, String)> = state.plugin_registry.plugins()
                            .map(|(id, name, _)| (id.to_string(), name.to_string()))
                            .collect();
                        for (id, name) in plugin_items {
                            let visible = state.plugin_registry.is_visible(&id);
                            let _tok = if visible { Some(ui.push_style_color(imgui::StyleColor::Text, [0.0, 1.0, 0.0, 1.0])) } else { None };
                            if ui.menu_item(&name) {
                                state.plugin_registry.toggle_visible(&id);
                            }
                            drop(_tok);
                        }
                        ui.separator();
                        if ui.menu_item("MCP server…") {
                            state.embedded_mcp.show_window = true;
                        }
                    });

                    ui.menu("Help", || {
                        if ui.menu_item("Keyboard Shortcuts") {
                            state.show_shortcuts = true;
                        }
                        ui.separator();
                        if ui.menu_item("About DERMO") {
                            state.about_dialog.show();
                        }
                    });

                    // Version display on the right
                    ui.same_line();
                    let avail_width = ui.content_region_avail()[0];
                    let version_text = env!("CARGO_PKG_VERSION");
                    let version_width = ui.calc_text_size(version_text)[0];
                    ui.dummy([avail_width - version_width, 0.0]);
                    ui.same_line();
                    ui.text_colored([0.5, 0.5, 0.5, 1.0], version_text);
                });

                // Status bar
                let window_size = window.inner_size();
                ui.set_cursor_pos([0.0, window_size.height as f32 / hidpi_factor as f32 - 25.0]);
                ui.child_window("Status")
                    .size([window_size.width as f32 / hidpi_factor as f32, 25.0])
                    .build(|| {
                        if state.loading {
                            // Show loading progress
                            ui.text_colored([1.0, 0.8, 0.3, 1.0],
                                format!("Loading... {:.0}% ({})", state.loading_progress, state.loading_total)
                            );
                        } else if let Some(ref msg) = state.status_message {
                            ui.text(msg);
                        } else if state.file_loaded {
                            ui.text(format!(
                                "Messages: {} | Cluster: {} | Position: {}",
                                state.messages.len(),
                                if state.cluster_loaded { "Loaded" } else { "None" },
                                state.playback.position()
                            ));
                        } else {
                            ui.text("Open a FlexRay log (CSV) to begin (File > Open FlexRay Log...)");
                        }
                    });

                // Create a dockspace over the main viewport
                // This allows windows to be docked/rearranged within the main window
                // Windows can be dragged and docked to different areas, but stay within the app
                ui.dockspace_over_main_viewport();

                // Render windows - these will dock into the dockspace above
                // Windows can be rearranged by dragging their tabs/bars

                if state.show_messages {
                    state.message_list.render(
                        &ui,
                        "Messages",
                        &mut state.show_messages,
                        state.playback.is_playing(),
                        state
                            .file_secondary_loaded
                            .then_some(&mut state.message_list_secondary),
                    );
                }
                if state.file_secondary_loaded && state.show_messages_secondary {
                    state.message_list_secondary.render(
                        &ui,
                        "Messages (B)",
                        &mut state.show_messages_secondary,
                        state.playback.is_playing(),
                        Some(&mut state.message_list),
                    );
                }

                // Process incremental chart data loading (runs even when charts window is hidden)
                state.process_pending_signal_loads();

                if state.show_charts {
                    let current_time = state.playback.current_time();
                    ui.window("Charts")
                        .size([600.0, 350.0], Condition::FirstUseEver)
                        .position([400.0, 30.0], Condition::FirstUseEver)
                        .opened(&mut state.show_charts)
                        .build(|| {
                            state.charts.set_secondary_log_loaded(state.file_secondary_loaded);
                            state.charts.render(
                                ui,
                                current_time,
                                state.playback.is_playing(),
                                state.playback.speed(),
                                state.playback.chart_loop_enabled(),
                                state.playback.chart_loop_start(),
                                state.playback.chart_loop_end(),
                                if state.cluster_loaded {
                                    Some(&state.cluster_file)
                                } else {
                                    None
                                },
                            );
                        });

                    // Handle seek request from chart click
                    // All values from chart are relative offsets from current time
                    // Positive = forward, Negative = backward
                    if let Some(offset_secs) = state.charts.take_seek_request() {
                        if let Some(current) = state.playback.current_time() {
                            let new_time = current + chrono::Duration::milliseconds((offset_secs * 1000.0) as i64);
                            state.playback.seek_to_time(Some(new_time));
                            state.seek_triggered_ui_update = true;
                        }
                    }

                    // Handle timeline actions from charts (play/pause/speed)
                    if let Some(timeline_action) = state.charts.take_timeline_action() {
                        use dermo::ui::multi_graph::TimelineAction;
                        match timeline_action {
                            TimelineAction::Play => state.playback.play(),
                            TimelineAction::Pause => state.playback.pause(),
                            TimelineAction::SetPlaybackSpeed(s) => state.playback.set_speed(s),
                            TimelineAction::SetChartLoopEnabled(v) => {
                                state.playback.set_chart_loop_enabled(v);
                            }
                            TimelineAction::MarkChartLoopStart => {
                                if let Some(t) = state.playback.current_time() {
                                    state.playback.set_chart_loop_start(t);
                                }
                            }
                            TimelineAction::MarkChartLoopEnd => {
                                if let Some(t) = state.playback.current_time() {
                                    state.playback.set_chart_loop_end(t);
                                }
                            }
                            TimelineAction::ClearChartLoopRange => {
                                state.playback.clear_chart_loop_range();
                            }
                            TimelineAction::None => {}
                        }
                    }
                }

                // Hardware Manager with action handling
                if state.show_hardware_manager {
                    let action = state.hardware_manager.render(&ui, &mut state.show_hardware_manager);
                    match action {
                        LiveModeAction::Connect { interface, config } => {
                            info!("[DERMO] Connect: {} @ {} baud", interface, config.baud_rate);

                            // Determine interface type
                            let interface_type = if interface.starts_with("mock://") {
                                info!("[DERMO] Interface type: Virtual (mock)");
                                InterfaceType::Virtual
                            } else {
                                info!("[DERMO] Interface type: Serial");
                                InterfaceType::Serial
                            };

                            info!("[DERMO] Calling flexray_collection.connect()...");
                            let result = rt.block_on(state.flexray_collection.connect(
                                &interface,
                                config.to_flexray_config(),
                                interface_type,
                            ));

                            info!("[DERMO] Connect result: {:?}", result);
                            match result {
                                Ok(bus_id) => {
                                    info!("[DERMO] Connecting as Bus {} (status will update when ready)...", bus_id);
                                    state.status_message = Some(format!("Connecting to {} as Bus {}...", interface, bus_id));
                                    state.hardware_manager.state_mut().add_connected_interface(
                                        bus_id,
                                        interface.clone(),
                                        dermo::hardware::flexray_manager::ConnectionStatus::Connecting,
                                    );
                                }
                                Err(e) => {
                                    error!("[DERMO] Connection FAILED: {}", e);
                                    state.status_message = Some(format!("Failed to connect: {}", e));
                                }
                            }
                        }
                        LiveModeAction::Disconnect => {
                            info!("Disconnect from all interfaces");
                            rt.block_on(state.flexray_collection.disconnect_all());
                            state.hardware_manager.state_mut().clear_connected_interfaces();
                            state.status_message = Some("Disconnected from FlexTera board".to_string());
                        }
                        LiveModeAction::DisconnectBus { bus_id } => {
                            info!("Disconnect Bus {}", bus_id);
                            match rt.block_on(state.flexray_collection.disconnect(bus_id)) {
                                Ok(()) => {
                                    state.hardware_manager.state_mut().remove_connected_interface(bus_id);
                                    state.status_message = Some(format!("Disconnected Bus {}", bus_id));
                                }
                                Err(e) => {
                                    state.status_message = Some(format!("Disconnect failed: {}", e));
                                }
                            }
                        }
                        LiveModeAction::DisconnectAll => {
                            info!("Disconnect all interfaces");
                            rt.block_on(state.flexray_collection.disconnect_all());
                            state.hardware_manager.state_mut().clear_connected_interfaces();
                            state.status_message = Some("Disconnected all interfaces".to_string());
                        }
                        LiveModeAction::StartRecording => {
                            info!("[DERMO] Recording started");
                            state.status_message = Some("Recording started".to_string());
                        }
                        LiveModeAction::StopRecording => {
                            let live_state = state.hardware_manager.state();
                            let msg_count = live_state.live_messages.len();
                            info!("[DERMO] Recording stopped - {} messages captured", msg_count);

                            if !live_state.live_messages.is_empty() {
                                // Convert live messages to FrMessage format and load into main state
                                let recorded_messages: Vec<FrMessage> = live_state.live_messages
                                    .iter()
                                    .map(|lm| {
                                        FrMessage::from_log_row(
                                            lm.timestamp,
                                            lm.bus,
                                            lm.id,
                                            FrPayload::from_slice(&lm.data),
                                        )
                                    })
                                    .collect();

                                // Load into main state
                                state.messages = recorded_messages.clone();
                                state.playback = PlaybackEngine::new(recorded_messages.clone());
                                state.message_list.set_messages(recorded_messages);
                                state.file_loaded = true;
                                state.initial_data_populated = false;

                                // Update charts time range based on recording
                                if let (Some(first), Some(last)) = (state.messages.first(), state.messages.last()) {
                                    state.charts.set_data_time_range(first.timestamp, last.timestamp);
                                }

                                // Pre-populate charts if DBC is loaded
                                if state.cluster_loaded {
                                    state.populate_chart_data();
                                }

                                info!("[DERMO] Loaded {} recorded messages into playback", state.messages.len());
                            }

                            state.status_message = Some(format!("Recording stopped - {} messages loaded into playback", msg_count));
                        }
                        LiveModeAction::SaveData => {
                            info!("[DERMO] Save data requested - {} messages", state.hardware_manager.state().live_messages.len());
                            // Save to CSV file
                            let live_state = state.hardware_manager.state();
                            if let Some(path) = dermo::ui::FileDialogs::export_csv_file() {
                                match std::fs::File::create(&path) {
                                    Ok(mut file) => {
                                        use std::io::Write;
                                        // Write CSV header matching 130b.csv format
                                        let _ = writeln!(file, "time,addr,bus,data");
                                        // Use recording_start for accurate relative timestamps
                                        let start_time = live_state.recording_start;
                                        // Write messages with actual relative time (realtime)
                                        for msg in &live_state.live_messages {
                                            // Calculate relative time in seconds with microsecond precision
                                            let rel_time = if let Some(start) = start_time {
                                                (msg.timestamp - start).num_microseconds().unwrap_or(0) as f64 / 1_000_000.0
                                            } else {
                                                0.0
                                            };
                                            // Data as hex string with 0x prefix
                                            let data_hex = if msg.data.is_empty() {
                                                "0x".to_string()
                                            } else {
                                                format!("0x{}", msg.data.iter()
                                                    .map(|b| format!("{:02X}", b))
                                                    .collect::<String>())
                                            };
                                            let _ = writeln!(file, "{:.3},0x{:03X},{},{}",
                                                rel_time, msg.id, msg.bus, data_hex);
                                        }
                                        state.status_message = Some(format!("Saved {} messages to {}", live_state.live_messages.len(), path.display()));
                                        info!("[DERMO] Saved {} messages to {}", live_state.live_messages.len(), path.display());
                                    }
                                    Err(e) => {
                                        state.status_message = Some(format!("Failed to save: {}", e));
                                        error!("[DERMO] Failed to save: {}", e);
                                    }
                                }
                            }
                        }
                        LiveModeAction::None => {}
                    }
                }

                // Poll for CAN messages when we have interfaces (including Connecting) - needed so status
                // can update from Connecting to Connected. Also used by live state and plugins.
                let has_interfaces = !state.hardware_manager.state().connected_interfaces.is_empty();
                let live_messages = if state.show_live_messages || state.hardware_manager.state().is_active || has_interfaces {
                    rt.block_on(state.flexray_collection.get_messages())
                } else {
                    Vec::new()
                };

                // Update live messages from CAN manager
                if state.show_live_messages || state.hardware_manager.state().is_active || has_interfaces {
                    // Sync interface stats from FlexRayManagerCollection
                    let stats = rt.block_on(state.flexray_collection.get_stats());
                    state.hardware_manager.state_mut().sync_interface_stats(&stats);

                    let live_state = state.hardware_manager.state_mut();
                    let is_recording = live_state.is_recording;

                    // Update live state with received messages - only add to buffer if recording
                    for msg in &live_messages {
                        // Only store messages if recording is active
                        if is_recording {
                            live_state.add_message(msg.message.id, msg.message.data.to_vec(), msg.message.bus);
                        }

                        // Always update statistics
                        live_state.stats.messages_received += 1;

                        // Update Messages panel with live data
                        state.message_list.update_message(&msg.message);

                        // Decode and add to charts if signals are charted
                        let decoded = state.signal_decoder.decode_message(&msg.message);
                        for signal in &decoded {
                            let key = format!("{}@bus{}", signal.name, msg.message.bus);
                            if state.charts.has_signal(&key) {
                                state.charts.add_point(&key, signal.physical_value, signal.raw_integer, msg.timestamp);
                            }
                        }
                    }

                    if state.show_live_messages {
                        let live_state_ref = state.hardware_manager.state();
                        state.live_message_window.render(&ui, live_state_ref, &mut state.show_live_messages);
                    }
                }

                // Message Sender window
                if state.show_message_sender {
                    let is_connected = state.hardware_manager.state().is_active;
                    if let Some((id, data)) = state.message_sender.render(&ui, is_connected, &mut state.show_message_sender) {
                        let payload = FrPayload::from_slice(&data);
                        let msg = FrMessage::from_csv_row(chrono::Utc::now(), 0, id, None, None, payload);
                        info!(
                            "[MessageSender] Sending FlexRay frame_key 0x{:08X} (bus {}, slot {}) to bus {}: {:02X?}",
                            msg.id, msg.bus, msg.slot_id, msg.bus, data
                        );
                        if let Err(e) = rt.block_on(state.flexray_collection.send_to_bus(msg.bus, msg.clone())) {
                            error!("[MessageSender] Failed to send: {}", e);
                        } else {
                            state.message_list.add_sent_message(&msg);
                        }
                    }
                }

                // Plugins - render visible plugins and process queued sends
                let connected_buses: Vec<u8> = state.hardware_manager.state()
                    .connected_interfaces
                    .iter()
                    .filter(|i| matches!(i.status, dermo::hardware::flexray_manager::ConnectionStatus::Connected))
                    .map(|i| i.bus_id)
                    .collect();
                let connected_interfaces: Vec<(u8, String)> = state.hardware_manager.state()
                    .connected_interfaces
                    .iter()
                    .filter(|i| matches!(i.status, dermo::hardware::flexray_manager::ConnectionStatus::Connected))
                    .map(|i| (i.bus_id, i.interface_name.clone()))
                    .collect();
                let is_connected = state.hardware_manager.state().is_active;

                // Build combined message buffer for plugins: playback (when file loaded) + live
                // Include discovery sample so existing sensors are found on load/connect
                state.plugin_message_buffer.clear();
                if state.file_loaded {
                    let discovery = state.playback.get_discovery_sample(10_000);
                    for msg in discovery {
                        state.plugin_message_buffer.push(ManagerMessage {
                            message: msg.clone(),
                            timestamp: msg.timestamp,
                        });
                    }
                    let window = state.playback.get_window(
                        Duration::seconds(60),
                        Duration::seconds(1),
                    );
                    for msg in window {
                        state.plugin_message_buffer.push(ManagerMessage {
                            message: msg.clone(),
                            timestamp: msg.timestamp,
                        });
                    }
                }
                // Live: include accumulated messages for discovery when connected
                if has_interfaces {
                    let live_state = state.hardware_manager.state();
                    let discovery_count = 10_000.min(live_state.live_messages.len());
                    let start = live_state.live_messages.len().saturating_sub(discovery_count);
                    for lm in &live_state.live_messages[start..] {
                        state.plugin_message_buffer.push(ManagerMessage {
                            message: FrMessage::from_log_row(
                                lm.timestamp,
                                lm.bus,
                                lm.id,
                                FrPayload::from_slice(&lm.data),
                            ),
                            timestamp: lm.timestamp,
                        });
                    }
                }
                state.plugin_message_buffer.extend(live_messages.iter().cloned());
                let has_playback = state.file_loaded;

                let plugin_ids: Vec<String> = state.plugin_registry.plugins()
                    .map(|(id, _, _)| id.to_string())
                    .collect();
                for id in &plugin_ids {
                    if state.plugin_registry.is_visible(id) {
                        let mut ctx = PluginContext {
                            queue_send: &mut state.plugin_send_queue,
                            is_connected,
                            has_playback,
                            connected_buses: &connected_buses,
                            connected_interfaces: &connected_interfaces,
                        };
                        state.plugin_registry.render_plugin(id, &ui, &mut ctx, &state.plugin_message_buffer);
                    }
                }

                // Process plugin queued messages (e.g. rusEFI wideband ECU status)
                for (bus_id, msg) in state.plugin_send_queue.drain(..) {
                    // Log commands (not ECU status which is sent every 10ms)
                    if msg.id != 0x0EF50000 {
                        info!(
                            "[Plugins] Sending CAN 0x{:08X} to bus {} ({} bytes): {:02X?}",
                            msg.id,
                            bus_id,
                            msg.data.len(),
                            msg.data
                        );
                    }
                    if let Err(e) = rt.block_on(state.flexray_collection.send_to_bus(bus_id, msg.clone())) {
                        error!("[Plugins] Failed to send: {}", e);
                    } else {
                        // Show sent messages in message list (TX, different color)
                        state.message_list.add_sent_message(&msg);
                    }
                }

                // Message Statistics window
                if state.show_message_stats {
                    state.message_stats.render(&ui, &mut state.show_message_stats);
                }

                // Pattern Analyzer window
                if state.show_pattern_analyzer {
                    state.pattern_analyzer.render(&ui, &mut state.show_pattern_analyzer);
                }

                // Bit Visualizer window - update with message data
                if state.show_bit_visualizer {
                    // Selection: Messages (B) takes precedence when that list has a row selected
                    if state.file_secondary_loaded {
                        if let Some(selected_msg) = state.message_list_secondary.selected_message() {
                            state.bit_visualizer.set_chart_keys_for_secondary_recording(true);
                            state
                                .bit_visualizer
                                .set_message(selected_msg.id, selected_msg.bus, &selected_msg.data, true);
                        } else if let Some(selected_msg) = state.message_list.selected_message() {
                            state.bit_visualizer.set_chart_keys_for_secondary_recording(false);
                            state
                                .bit_visualizer
                                .set_message(selected_msg.id, selected_msg.bus, &selected_msg.data, false);
                        }
                    } else if let Some(selected_msg) = state.message_list.selected_message() {
                        state.bit_visualizer.set_chart_keys_for_secondary_recording(false);
                        state
                            .bit_visualizer
                            .set_message(selected_msg.id, selected_msg.bus, &selected_msg.data, false);
                    }

                    // Playback: primary quadrants from Messages; B quadrants from Messages (B)
                    state.bit_visualizer.update_playback_quadrant_data(
                        &state.message_list,
                        &state.message_list_secondary,
                    );

                    // Get list of charted signals
                    let charted: Vec<String> = state.charts.get_charted_signals();
                    state.bit_visualizer.set_charted_signals(charted);

                    state.bit_visualizer.render(&ui, &mut state.cluster_file, &mut state.show_bit_visualizer);

                    // Check for chart toggle requests
                    if let Some(signal_name) = state.bit_visualizer.take_chart_toggle_request() {
                        let was_charted = state.charts.has_signal(&signal_name);

                        // signal_name is a bus-aware key from bit visualizer ("name@busN" or "~B")
                        state.charts.toggle_signal_by_key(&signal_name);
                        // If signal was newly added, populate its data
                        if !was_charted {
                            state.populate_chart_data_for_signal(&signal_name);
                        }
                    }

                    // Sync DBC changes to other components
                    state.signal_decoder.set_dbc(state.cluster_file.clone());
                }

                // Log window
                if state.show_log {
                    state.log_window.render(&ui, &mut state.show_log);
                }

                if state.show_mcp_signals {
                    let charted = state.charts.get_charted_signals();
                    render_mcp_signals_window(
                        &ui,
                        &mut state.show_mcp_signals,
                        &state.mcp_watch_signals,
                        &charted,
                        &mut state.mcp_signal_add_buffer,
                    );
                }

                // Keyboard Shortcuts help window
                if state.show_shortcuts {
                    state.shortcut_manager.render_help(&ui, &mut state.show_shortcuts);
                }

                if state.embedded_mcp.show_window || state.embedded_mcp.running {
                    state.sync_mcp_app_context();
                }
                if state.embedded_mcp.render(&ui, &rt, &state.mcp_app_context) {
                    state.save_settings();
                }

                // Export Dialog
                if let Some(export_request) = state.export_dialog.render(&ui) {
                    if let Some(path) = FileDialogs::export_csv_file() {
                        if let Ok(mut file) = std::fs::File::create(&path) {
                            use std::io::Write;
                            let _ = writeln!(file, "time,addr,bus,data");
                            let first_ts = state.messages.first().map(|m| m.timestamp);
                            for msg in &state.messages {
                                let rel_time = first_ts
                                    .map(|t| (msg.timestamp - t).num_microseconds().unwrap_or(0) as f64 / 1_000_000.0)
                                    .unwrap_or(0.0);
                                let data_hex = if msg.data.is_empty() {
                                    "0x".to_string()
                                } else {
                                    format!("0x{}", msg.data.iter().map(|b| format!("{:02X}", b)).collect::<String>())
                                };
                                let _ = writeln!(file, "{:.6},0x{:03X},{},{}", rel_time, msg.id, msg.bus, data_hex);
                            }
                            state.status_message = Some(format!("Exported {} messages to {}", state.messages.len(), path.display()));
                            info!("Exported {} messages to {}", state.messages.len(), path.display());
                        } else {
                            state.status_message = Some("Failed to create export file".to_string());
                        }
                    }
                }

                // About Dialog
                state.about_dialog.render(&ui);

                // No loading overlay - user can interact with UI while loading (status bar shows progress)

                // Prepare and render
                platform.prepare_render(&ui, &window);
                let draw_data = imgui.render();

                // Clear the screen before rendering
                unsafe {
                    gl_clear.clear_color(0.1, 0.1, 0.1, 1.0); // Dark gray background
                    gl_clear.clear(glow::COLOR_BUFFER_BIT);
                }

                renderer.render(draw_data).expect("Rendering failed");

                surface.swap_buffers(&context).expect("Failed to swap buffers");
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                state.embedded_mcp.stop();
                state.save_settings();
                #[cfg(target_os = "windows")]
                unsafe { FreeConsole(); }
                window_target.exit();
            }
            Event::WindowEvent { event: WindowEvent::Resized(size), .. } => {
                // Resize the GL surface to match the new window size
                if let (Some(w), Some(h)) = (
                    std::num::NonZeroU32::new(size.width),
                    std::num::NonZeroU32::new(size.height)
                ) {
                    unsafe {
                        surface.resize(&context, w, h);
                    }
                }
            }
            Event::WindowEvent { event: WindowEvent::ScaleFactorChanged { scale_factor, .. }, .. } => {
                // Update hidpi factor when moving between displays
                hidpi_factor = scale_factor;
            }
            Event::WindowEvent { event: WindowEvent::ModifiersChanged(mods), .. } => {
                modifiers = mods.state();
            }
            Event::WindowEvent { event: WindowEvent::KeyboardInput { ref event, .. }, .. } => {
                let ctrl = modifiers.control_key();
                let shift = modifiers.shift_key();
                let alt = modifiers.alt_key();
                match event.state {
                    ElementState::Pressed => {
                        let is_new = !held_keys.contains(&event.physical_key);
                        held_keys.insert(event.physical_key);
                        if is_new {
                            key_hold_start.insert(event.physical_key, Instant::now());
                        }
                        if !imgui.io().want_capture_keyboard {
                            if let Some(action) = state.shortcut_manager.action_for_key(event.physical_key, ctrl, shift, alt) {
                                match action {
                                    ShortcutAction::SeekForward => {
                                        state.playback.step_forward();
                                        state.seek_triggered_ui_update = true;
                                    }
                                    ShortcutAction::SeekBackward => {
                                        state.playback.step_back();
                                        state.seek_triggered_ui_update = true;
                                    }
                                    ShortcutAction::ZoomIn => state.charts.zoom_in(),
                                    ShortcutAction::ZoomOut => state.charts.zoom_out(),
                                    _ => {}
                                }
                            }
                        }
                    }
                    ElementState::Released => {
                        held_keys.remove(&event.physical_key);
                        key_hold_start.remove(&event.physical_key);
                    }
                }
            }
            _ => {}
        }

        platform.handle_event(imgui.io_mut(), &window, &event);
    }).expect("EventLoop error");
}
