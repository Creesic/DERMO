pub mod engine;

pub use engine::{messages_in_time_window, PlaybackEngine};

use crate::core::CanMessage;
use chrono::{DateTime, Utc};

/// Playback state
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlaybackState {
    Stopped,
    Playing,
    Paused,
}

/// Playback configuration
#[derive(Debug, Clone)]
pub struct PlaybackConfig {
    pub speed: f64,  // 1.0 = real-time, 2.0 = 2x speed
    pub loop_playback: bool,
    /// When true and both bounds are set with start < end, playback jumps back to start when time reaches end.
    pub chart_loop_enabled: bool,
    pub chart_loop_start: Option<DateTime<Utc>>,
    pub chart_loop_end: Option<DateTime<Utc>>,
}
