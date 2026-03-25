pub mod multi_graph;
pub mod live_mode;
pub mod statistics;
pub mod shortcuts;
pub mod windows;
pub mod dialogs;
pub mod bit_visualizer;
pub mod log_window;
pub mod mcp_embedded;

pub use multi_graph::{MultiSignalGraph, SignalInfo, parse_signal_chart_key};
pub use live_mode::{HardwareManagerWindow, LiveModeState, LiveModeAction, LiveMessageWindow, MessageSenderWindow};
pub use statistics::{MessageStatistics, MessageStatsWindow, PatternAnalyzer, PatternAnalyzerWindow};
pub use shortcuts::{ShortcutManager, ShortcutAction, ExportDialog, AboutDialog, ExportRequest, ExportType};
pub use windows::{MessageListWindow, MessageState, MessageDirection};
pub use dialogs::FileDialogs;
pub use bit_visualizer::BitVisualizerWindow;
pub use log_window::LogWindow;
pub use mcp_embedded::EmbeddedMcpPanel;
