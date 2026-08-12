use imgui::{ColorEditFlags, SelectableFlags, Ui, MouseButton};
use chrono::{DateTime, Utc, Duration};
use std::collections::{HashMap, HashSet};
use std::ffi::CString;

use crate::core::ClusterFile;

// --- Secondary recording time axis (single invariant) ---
//
// Secondary samples store `t_raw` from the B log. We plot them on the **primary** chart time axis as:
//     `t_axis = t_raw + align`   where `align` is `secondary_alignment_offset_secs` as [`Duration`].
//
// A point should appear in the visible primary window `[time_start, time_end]` iff
//     `t_axis ∈ [time_start, time_end]`
// iff `t_raw ∈ [time_start - align, time_end - align]`.
//
// So: **subtract** `align` from window edges when slicing raw `data_points`, and **add** `align` to each
// raw timestamp when mapping to x (same relationship, not a sign mismatch).

/// `t_axis = t_raw + align`. For primary series, `align` is zero.
#[inline]
fn raw_to_primary_axis_time(raw: DateTime<Utc>, align: Duration) -> DateTime<Utc> {
    raw + align
}

/// Presets for chart playback speed (engine clamps to 0.05–10×).
const CHART_PLAYBACK_SPEED_PRESETS: &[f64] =
    &[0.05, 0.1, 0.25, 0.5, 0.75, 1.0, 2.0, 4.0, 10.0];

fn format_playback_speed_short(speed: f64) -> String {
    if (speed - speed.round()).abs() < 1e-6 {
        format!("{}", speed as i64)
    } else if (speed * 10.0 - (speed * 10.0).round()).abs() < 1e-6 {
        format!("{:.1}", speed)
    } else {
        format!("{:.2}", speed)
    }
}

/// True when a Charts toolbar popup is open (avoids scrubbing/slider dragging stealing clicks).
fn chart_toolbar_popup_open() -> bool {
    unsafe {
        let shared = CString::new("shared_y_popup").unwrap();
        let speed = CString::new("chart_playback_speed_popup").unwrap();
        let chart_loop = CString::new("chart_loop_popup").unwrap();
        imgui::sys::igIsPopupOpen_Str(shared.as_ptr(), 0)
            || imgui::sys::igIsPopupOpen_Str(speed.as_ptr(), 0)
            || imgui::sys::igIsPopupOpen_Str(chart_loop.as_ptr(), 0)
    }
}

/// Same decoded label as the bit visualizer's blue column: VAL_ enum text, or physical + unit.
fn dbc_decoded_label_like_bitviz(dbc: &ClusterFile, msg_id: u32, signal_name: &str, raw_i64: i64) -> Option<String> {
    let msg = dbc.get_message(msg_id)?;
    let sig = msg.signals.iter().find(|s| s.name == signal_name)?;
    if let Some(desc) = dbc
        .value_tables
        .get(&sig.name)
        .and_then(|descriptions| descriptions.iter().find(|d| d.value == raw_i64).map(|d| d.description.clone()))
    {
        return Some(desc);
    }
    let physical_value = (raw_i64 as f64) * sig.factor + sig.offset;
    Some(match &sig.unit {
        Some(u) if !u.is_empty() => format!("{:.3} {}", physical_value, u),
        _ => format!("{:.3}", physical_value),
    })
}

/// Distinct series colors (RGBA). Assignment avoids reusing a color already in use.
const SERIES_COLOR_PALETTE: &[[f32; 4]] = &[
    [0.0, 0.75, 1.0, 1.0],
    [1.0, 0.4, 0.4, 1.0],
    [0.4, 1.0, 0.4, 1.0],
    [1.0, 1.0, 0.4, 1.0],
    [1.0, 0.4, 1.0, 1.0],
    [0.4, 1.0, 1.0, 1.0],
    [1.0, 0.6, 0.2, 1.0],
    [0.6, 0.4, 1.0, 1.0],
    [0.85, 0.85, 1.0, 1.0],
    [0.35, 0.55, 0.95, 1.0],
    [0.95, 0.45, 0.55, 1.0],
    [0.5, 0.85, 0.45, 1.0],
    [1.0, 0.75, 0.35, 1.0],
    [0.45, 0.75, 0.85, 1.0],
];

#[inline]
fn series_colors_close(a: [f32; 4], b: [f32; 4]) -> bool {
    const EPS: f32 = 0.055;
    (a[0] - b[0]).abs() < EPS && (a[1] - b[1]).abs() < EPS && (a[2] - b[2]).abs() < EPS
}

/// Golden-ratio hue steps when the fixed palette is exhausted.
fn distinct_fallback_color(slot: usize) -> [f32; 4] {
    let golden = 0.618033988749895_f32;
    let h = ((slot as f32 * golden) % 1.0).max(0.0);
    let s = 0.68_f32;
    let v = 0.93_f32;
    let (r, g, b) = hsv_to_rgb(h, s, v);
    [r, g, b, 1.0]
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (f32, f32, f32) {
    let i = (h * 6.0).floor();
    let f = h * 6.0 - i;
    let p = v * (1.0 - s);
    let q = v * (1.0 - f * s);
    let t = v * (1.0 - (1.0 - f) * s);
    match (i as i32).rem_euclid(6) {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    }
}

/// Raw-time bounds whose mapped axis times fall in `[time_start, time_end]` (inclusive on the slice logic we use elsewhere).
#[inline]
fn raw_time_window_matching_primary_visible_range(
    time_start: DateTime<Utc>,
    time_end: DateTime<Utc>,
    align: Duration,
) -> (DateTime<Utc>, DateTime<Utc>) {
    (time_start - align, time_end - align)
}

/// A single data series for plotting
#[derive(Clone)]
pub struct DataSeries {
    pub name: String,
    pub msg_id: u32,
    pub bus: u8,
    /// When true, points come from the secondary recording; timestamps align via [`MultiSignalGraph::secondary_alignment_offset_secs`].
    pub is_secondary: bool,
    /// `(physical, raw_integer, time)` — physical matches DBC scaling; raw is the decoded integer on the bus.
    pub data_points: Vec<(f64, i64, DateTime<Utc>)>,
    pub color: [f32; 4],
    pub visible: bool,
    max_points: usize,
}

impl DataSeries {
    pub fn new(name: String, msg_id: u32, bus: u8, color: [f32; 4], is_secondary: bool) -> Self {
        Self {
            name,
            msg_id,
            bus,
            is_secondary,
            data_points: Vec::new(),
            color,
            visible: true,
            max_points: 200000,  // Increased to handle large datasets
        }
    }

    pub fn add_point(&mut self, value: f64, raw_integer: i64, timestamp: DateTime<Utc>) {
        self.data_points.push((value, raw_integer, timestamp));

        // Batch trim: only drain when 10% over max, trim back to 90% of max.
        // This amortizes the O(n) memmove cost across many insertions.
        let threshold = self.max_points + self.max_points / 10;
        if self.data_points.len() > threshold {
            let keep_from = self.data_points.len() - self.max_points;
            self.data_points.drain(0..keep_from);
        }
    }

    pub fn clear(&mut self) {
        self.data_points.clear();
    }

    /// Get min/max value in the time window. Uses binary search to slice — O(log n + k) instead of O(n).
    /// Critical for performance with large logs: previously iterated all 200k+ points per call.
    pub fn get_value_range_in_window(&self, time_start: DateTime<Utc>, time_end: DateTime<Utc>) -> (f64, f64) {
        let start_idx = self.data_points.partition_point(|(_, _, ts)| *ts < time_start);
        let end_idx = self.data_points.partition_point(|(_, _, ts)| *ts <= time_end);
        let window = &self.data_points[start_idx..end_idx];

        let (min, max) = window.iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(min, max), (v, _, _)| {
                (min.min(*v), max.max(*v))
            });

        if min == f64::INFINITY {
            (0.0, 1.0)
        } else {
            (min, max)
        }
    }

    pub fn current_value(&self) -> Option<f64> {
        self.data_points.last().map(|(v, _, _)| *v)
    }

    /// Value at `primary_time` on the chart axis: looks up raw sample at `primary_time - align`
    /// (inverse of `raw_to_primary_axis_time`).
    pub fn get_value_at_primary_time(&self, primary_time: DateTime<Utc>, align: Duration) -> Option<f64> {
        let raw = primary_time - align;
        self.get_value_at_time(raw)
    }

    pub fn get_value_and_raw_at_primary_time(
        &self,
        primary_time: DateTime<Utc>,
        align: Duration,
    ) -> Option<(f64, i64)> {
        let t = primary_time - align;
        self.get_value_and_raw_at_time(t)
    }

    /// Get interpolated physical value at a specific time. Returns None if outside data range.
    pub fn get_value_at_time(&self, t: DateTime<Utc>) -> Option<f64> {
        self.get_value_and_raw_at_time(t).map(|(v, _)| v)
    }

    /// Physical value (linearly interpolated) and raw integer from the nearer sample in time.
    pub fn get_value_and_raw_at_time(&self, t: DateTime<Utc>) -> Option<(f64, i64)> {
        let idx = self.data_points.partition_point(|(_, _, ts)| *ts < t);
        if idx == 0 {
            return self.data_points.first().map(|(v, r, _)| (*v, *r));
        }
        if idx >= self.data_points.len() {
            return self.data_points.last().map(|(v, r, _)| (*v, *r));
        }
        let (v_prev, r_prev, t_prev) = self.data_points[idx - 1];
        let (v_next, r_next, t_next) = self.data_points[idx];
        let dt = (t_next - t_prev).num_milliseconds() as f64;
        let phys = if dt <= 0.0 {
            v_next
        } else {
            let frac = (t - t_prev).num_milliseconds() as f64 / dt;
            v_prev + frac * (v_next - v_prev)
        };
        let ms_prev = (t - t_prev).num_milliseconds().abs();
        let ms_next = (t_next - t).num_milliseconds().abs();
        let raw = if ms_prev <= ms_next { r_prev } else { r_next };
        Some((phys, raw))
    }
}

/// Signal information for the picker
#[derive(Clone)]
pub struct SignalInfo {
    pub name: String,
    pub msg_id: u32,
    pub bus: u8,
    pub msg_name: String,
    pub unit: String,
}

impl SignalInfo {
    /// Get the display name including bus information
    pub fn display_name(&self) -> String {
        format!("{} [Bus {}]", self.name, self.bus)
    }

    /// Get the unique key for this signal (name + bus)
    pub fn key(&self) -> String {
        format!("{}@bus{}", self.name, self.bus)
    }

    /// Chart key for the secondary recording (suffix `~B`).
    pub fn key_secondary(&self) -> String {
        format!("{}@bus{}~B", self.name, self.bus)
    }
}

/// Parse chart series keys: `Name@busN` (primary) or `Name@busN~B` (secondary).
pub fn parse_signal_chart_key(key: &str) -> Option<(&str, u8, bool)> {
    let (rest, secondary) = key
        .strip_suffix("~B")
        .map(|s| (s, true))
        .unwrap_or((key, false));
    let pos = rest.find("@bus")?;
    let name = &rest[..pos];
    let bus = rest[pos + 4..].parse().ok()?;
    Some((name, bus, secondary))
}

/// Timeline actions emitted by the chart widget
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TimelineAction {
    None,
    Play,
    Pause,
    SetPlaybackSpeed(f64),
    SetChartLoopEnabled(bool),
    MarkChartLoopStart,
    MarkChartLoopEnd,
    ClearChartLoopRange,
}

/// Charts panel with signal picker - Cabana-style
pub struct MultiSignalGraph {
    series: HashMap<String, DataSeries>,  // Key: "signal_name@busN"
    available_signals: Vec<SignalInfo>,
    show_legend: bool,
    /// Signal keys that share a Y axis (2+ required for effect)
    shared_y_signals: HashSet<String>,
    time_window_secs: f32,
    graph_height: f32,
    show_signal_picker: bool,
    signal_filter: String,
    selected_signals: HashSet<String>,  // Keys: "signal_name@busN"
    /// Pending seek request (offset in seconds from current time)
    seek_request: Option<f32>,
    /// Track if zoom slider is being dragged
    slider_dragging: bool,
    /// Track if timeline slider is being dragged
    timeline_dragging: bool,
    /// Track if secondary alignment slider is being dragged
    offset_slider_dragging: bool,
    /// Pending timeline action
    timeline_action: Option<TimelineAction>,
    /// Overall data time range (independent of charted signals)
    data_start_time: Option<DateTime<Utc>>,
    data_end_time: Option<DateTime<Utc>>,
    /// Second CAN log is available (drives signal picker + offset row).
    secondary_log_loaded: bool,
    /// Seconds added to secondary timestamps when drawn on the primary time axis (alignment).
    pub secondary_alignment_offset_secs: f32,
    /// Legend live value: when key is in set, show DBC decoded (blue); otherwise gray `{:.4}` physical.
    legend_value_show_cluster: HashSet<String>,
}

impl MultiSignalGraph {
    pub fn new() -> Self {
        Self {
            series: HashMap::new(),
            available_signals: Vec::new(),
            show_legend: true,
            shared_y_signals: HashSet::new(),
            time_window_secs: 5.0,
            graph_height: 200.0,
            show_signal_picker: false,
            signal_filter: String::new(),
            selected_signals: HashSet::new(),
            seek_request: None,
            slider_dragging: false,
            timeline_dragging: false,
            offset_slider_dragging: false,
            timeline_action: None,
            data_start_time: None,
            data_end_time: None,
            secondary_log_loaded: false,
            secondary_alignment_offset_secs: 0.0,
            legend_value_show_cluster: HashSet::new(),
        }
    }

    pub fn set_secondary_log_loaded(&mut self, loaded: bool) {
        self.secondary_log_loaded = loaded;
    }

    fn secondary_align_duration(&self, is_secondary: bool) -> Duration {
        if is_secondary {
            Duration::milliseconds((self.secondary_alignment_offset_secs * 1000.0) as i64)
        } else {
            Duration::zero()
        }
    }

    /// Take and clear any pending seek request
    pub fn take_seek_request(&mut self) -> Option<f32> {
        self.seek_request.take()
    }

    /// Zoom in (smaller time window, more detail)
    pub fn zoom_in(&mut self) {
        self.time_window_secs = (self.time_window_secs * 0.85).max(1.0);
    }

    /// Zoom out (larger time window, less detail)
    pub fn zoom_out(&mut self) {
        let max_secs = self.series.values()
            .filter_map(|s| {
                let first = s.data_points.first()?.2;
                let last = s.data_points.last()?.2;
                Some((last - first).num_seconds() as f32)
            })
            .max_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
            .unwrap_or(60.0)
            .max(5.0);
        self.time_window_secs = (self.time_window_secs * 1.18).min(max_secs);
    }

    /// Take and clear any pending timeline action
    pub fn take_timeline_action(&mut self) -> Option<TimelineAction> {
        self.timeline_action.take()
    }

    /// Set available signals from DBC
    pub fn set_available_signals(&mut self, signals: Vec<SignalInfo>) {
        self.available_signals = signals;
    }

    /// Set the overall data time range (independent of charted signals)
    pub fn set_data_time_range(&mut self, start: DateTime<Utc>, end: DateTime<Utc>) {
        self.data_start_time = Some(start);
        self.data_end_time = Some(end);
    }

    /// Clear the data time range
    pub fn clear_time_range(&mut self) {
        self.data_start_time = None;
        self.data_end_time = None;
    }

    /// Check if a signal is charted
    pub fn has_signal(&self, key: &str) -> bool {
        self.series.contains_key(key)
    }

    /// Get list of charted signal names
    pub fn get_charted_signals(&self) -> Vec<String> {
        self.series.keys().cloned().collect()
    }

    /// Toggle a signal on/off the chart by key (`name@busN` or `name@busN~B`)
    pub fn toggle_signal_by_key(&mut self, key: &str) {
        if self.series.contains_key(key) {
            self.series.remove(key);
            self.selected_signals.remove(key);
            self.shared_y_signals.remove(key);
            return;
        }
        if let Some((name, bus, secondary)) = parse_signal_chart_key(key) {
            if let Some(template) = self.available_signals.iter().find(|s| s.name == name) {
                let mut info = template.clone();
                info.bus = bus;
                if secondary {
                    self.add_signal_secondary(&info);
                } else {
                    self.add_signal(&info);
                }
            }
        }
    }

    /// Add a signal from the primary recording.
    pub fn add_signal(&mut self, info: &SignalInfo) {
        self.add_signal_inner(info, false);
    }

    /// Add a signal from the secondary recording (overlaid with alignment offset).
    pub fn add_signal_secondary(&mut self, info: &SignalInfo) {
        self.add_signal_inner(info, true);
    }

    fn add_signal_inner(&mut self, info: &SignalInfo, secondary: bool) {
        let key = if secondary { info.key_secondary() } else { info.key() };
        if self.series.contains_key(&key) {
            return;
        }

        let color = self.pick_unused_series_color();
        let series = DataSeries::new(info.name.clone(), info.msg_id, info.bus, color, secondary);
        self.series.insert(key.clone(), series);
        self.selected_signals.insert(key);
    }

    /// Remove a signal from the chart by key
    pub fn remove_signal(&mut self, key: &str) {
        self.series.remove(key);
        self.selected_signals.remove(key);
        self.shared_y_signals.remove(key);
        self.legend_value_show_cluster.remove(key);
    }

    /// Restore chart signals from savestate (keys like `signal@bus0` or `signal@bus0~B`)
    pub fn restore_signals(&mut self, keys: &[String]) {
        for key in keys {
            if self.series.contains_key(key) {
                continue;
            }
            if let Some((name, bus, secondary)) = parse_signal_chart_key(key) {
                if let Some(template) = self.available_signals.iter().find(|s| s.name == name) {
                    let mut info = template.clone();
                    info.bus = bus;
                    if secondary {
                        self.add_signal_secondary(&info);
                    } else {
                        self.add_signal(&info);
                    }
                }
            }
        }
    }

    /// Remove all series that use the secondary recording (`~B` keys).
    pub fn clear_secondary_series(&mut self) {
        let keys: Vec<String> = self.series.keys().filter(|k| k.ends_with("~B")).cloned().collect();
        for k in keys {
            self.remove_signal(&k);
        }
        self.secondary_alignment_offset_secs = 0.0;
    }

    /// Add a data point to a series
    pub fn add_point(&mut self, key: &str, value: f64, raw_integer: i64, timestamp: DateTime<Utc>) {
        if let Some(series) = self.series.get_mut(key) {
            series.add_point(value, raw_integer, timestamp);
        }
    }

    /// Clear all data (keep signals, just clear values)
    pub fn clear_data(&mut self) {
        for series in self.series.values_mut() {
            series.clear();
        }
    }

    /// Clear only series that use the secondary recording (keep primary points).
    pub fn clear_secondary_data_only(&mut self) {
        for series in self.series.values_mut() {
            if series.is_secondary {
                series.clear();
            }
        }
    }

    /// Clear everything including signals
    pub fn clear(&mut self) {
        self.series.clear();
        self.selected_signals.clear();
        self.shared_y_signals.clear();
        self.legend_value_show_cluster.clear();
    }

    /// Pick a palette color not already used by another series (falls back to generated hue).
    fn pick_unused_series_color(&self) -> [f32; 4] {
        let used: Vec<[f32; 4]> = self.series.values().map(|s| s.color).collect();
        for c in SERIES_COLOR_PALETTE {
            if !used.iter().any(|u| series_colors_close(*u, *c)) {
                return *c;
            }
        }
        distinct_fallback_color(self.series.len().max(1))
    }

    /// Next color when the user clicks the legend swatch: cycle palette, avoiding colors used by other series.
    fn cycle_series_swatch_color(current: [f32; 4], others: &[[f32; 4]]) -> [f32; 4] {
        let n = SERIES_COLOR_PALETTE.len();
        let start = SERIES_COLOR_PALETTE
            .iter()
            .position(|c| series_colors_close(*c, current))
            .unwrap_or(0);
        for step in 1..=n {
            let cand = SERIES_COLOR_PALETTE[(start + step) % n];
            if !others.iter().any(|u| series_colors_close(*u, cand)) {
                return cand;
            }
        }
        distinct_fallback_color(start + others.len() + 1)
    }

    /// Get list of charted signal names
    pub fn charted_signals(&self) -> Vec<&str> {
        self.series.keys().map(|s| s.as_str()).collect()
    }

    /// Render the charts panel
    /// Shows a sliding time window around current_time.
    /// `dbc` is used to show the same decoded value text as the bit visualizer (enum / physical + unit).
    pub fn render(
        &mut self,
        ui: &Ui,
        current_time: Option<DateTime<Utc>>,
        _is_playing: bool,
        playback_speed: f64,
        chart_loop_enabled: bool,
        chart_loop_start: Option<DateTime<Utc>>,
        chart_loop_end: Option<DateTime<Utc>>,
        dbc: Option<&ClusterFile>,
    ) {
        // Toolbar: +, Shared Y, Play controls, Timeline slider, Window slider — all on one row
        if ui.small_button("+") {
            self.show_signal_picker = !self.show_signal_picker;
        }
        ui.same_line();
        let shared_count = self.shared_y_signals.len();
        let preview = if shared_count >= 2 {
            format!("Shared Y ({})", shared_count)
        } else {
            "Shared Y".to_string()
        };
        if ui.small_button(&preview) {
            ui.open_popup("shared_y_popup");
        }
        if let Some(_popup) = ui.begin_popup("shared_y_popup") {
            ui.text("Signals sharing Y axis:");
            ui.separator();
            let series_keys: Vec<String> = self.series.keys().cloned().collect();
            for key in &series_keys {
                if let Some(series) = self.series.get(key) {
                    let mut checked = self.shared_y_signals.contains(key);
                    let label = format!("{} [Bus {}]", series.name, series.bus);
                    if ui.checkbox(&label, &mut checked) {
                        if checked {
                            self.shared_y_signals.insert(key.clone());
                        } else {
                            self.shared_y_signals.remove(key);
                        }
                    }
                }
            }
            if series_keys.is_empty() {
                ui.text_colored([0.5, 0.5, 0.5, 1.0], "  (no signals charted)");
            }
        }
        ui.same_line_with_spacing(0.0, 6.0);
        if ui.small_button(if _is_playing { "||" } else { ">" }) {
            self.timeline_action = Some(if _is_playing { TimelineAction::Pause } else { TimelineAction::Play });
        }
        ui.same_line();
        let speed_btn = format!("{}x###chart_speed_btn", format_playback_speed_short(playback_speed));
        if ui.small_button(&speed_btn) {
            ui.open_popup("chart_playback_speed_popup");
        }
        if let Some(_popup) = ui.begin_popup("chart_playback_speed_popup") {
            ui.text("Playback speed");
            ui.separator();
            for &s in CHART_PLAYBACK_SPEED_PRESETS {
                let row = format!("{}x", format_playback_speed_short(s));
                let selected = (playback_speed - s).abs() < 1e-5;
                if ui.selectable_config(&row).selected(selected).build() {
                    self.timeline_action = Some(TimelineAction::SetPlaybackSpeed(s));
                    ui.close_current_popup();
                }
            }
        }
        ui.same_line();
        let loop_range_ok = match (chart_loop_start, chart_loop_end) {
            (Some(a), Some(b)) => a < b,
            _ => false,
        };
        if ui.small_button("∞###chart_loop_btn") {
            ui.open_popup("chart_loop_popup");
        }
        if let Some(_popup) = ui.begin_popup("chart_loop_popup") {
            ui.text("Loop playback between two times (set from playhead).");
            ui.separator();
            let mut loop_on = chart_loop_enabled;
            if ui.checkbox("Loop active", &mut loop_on) {
                self.timeline_action = Some(TimelineAction::SetChartLoopEnabled(loop_on));
            }
            if !loop_range_ok {
                ui.text_disabled("Set both start and end (playhead + buttons below).");
            }
            if ui.small_button("Set loop start at playhead") {
                self.timeline_action = Some(TimelineAction::MarkChartLoopStart);
            }
            ui.same_line();
            if ui.small_button("Set loop end at playhead") {
                self.timeline_action = Some(TimelineAction::MarkChartLoopEnd);
            }
            if ui.small_button("Clear loop range") {
                self.timeline_action = Some(TimelineAction::ClearChartLoopRange);
            }
            match (chart_loop_start, chart_loop_end, self.data_start_time) {
                (Some(s), Some(e), Some(ds)) if s < e => {
                    ui.text(format!(
                        "Range: {:.2}s → {:.2}s (span {:.2}s)",
                        (s - ds).num_milliseconds() as f64 / 1000.0,
                        (e - ds).num_milliseconds() as f64 / 1000.0,
                        (e - s).num_milliseconds() as f64 / 1000.0,
                    ));
                }
                (Some(s), Some(e), None) if s < e => {
                    ui.text(format!(
                        "Span {:.2}s (absolute range)",
                        (e - s).num_milliseconds() as f64 / 1000.0,
                    ));
                }
                (Some(s), Some(e), Some(ds)) => {
                    ui.text_colored([0.8, 0.5, 0.3, 1.0], "Start and end out of order — use Clear or set again.");
                    ui.text(format!(
                        "(start {:.2}s, end {:.2}s from log 0)",
                        (s - ds).num_milliseconds() as f64 / 1000.0,
                        (e - ds).num_milliseconds() as f64 / 1000.0,
                    ));
                }
                (Some(_), Some(_), None) => {
                    ui.text_colored([0.8, 0.5, 0.3, 1.0], "Start and end out of order — use Clear or set again.");
                }
                _ => ui.text_disabled("No range set yet."),
            }
        }
        ui.same_line_with_spacing(0.0, 10.0);

        // Sliders on same row — only show when we have data (CSV loaded)
        if let (Some(_data_start), Some(_data_end)) = (self.data_start_time, self.data_end_time) {
            // Remaining width on this row (same coordinate system as the graph below). Do not mix
            // last-frame full width with current cursor — that breaks after dock/resize and mis-sizes
            // the child vs. the actual Charts window.
            let avail = (ui.content_region_avail()[0] - 8.0).max(10.0);
            let timeline_width = avail * 0.70;
            let window_width = avail * 0.30;
            let slider_rows = if self.secondary_log_loaded { 36.0 } else { 18.0 };

            ui.child_window("##chart_sliders")
                .size([avail, slider_rows])
                .border(false)
                .build(|| {
                    ui.group(|| {
                        // Timeline scrubber - using overall data time range
                        if let (Some(data_start), Some(data_end)) = (self.data_start_time, self.data_end_time) {
                            let total_duration_secs = (data_end - data_start).num_seconds() as f32;
                            let total_duration_secs = total_duration_secs.max(5.0);

                            if let Some(ct) = current_time {
                                let current_offset = (ct - data_start).num_seconds() as f32;
                                let timeline_pos = (current_offset / total_duration_secs).clamp(0.0, 1.0);

                                if let Some(new_pos) = self.timeline_slider_widget(
                                    ui,
                                    "##timeline_slider",
                                    timeline_pos,
                                    total_duration_secs,
                                    timeline_width,
                                    data_start,
                                    chart_loop_start,
                                    chart_loop_end,
                                    chart_loop_enabled,
                                ) {
                                    let new_offset = new_pos * total_duration_secs;
                                    let target_time = data_start + Duration::seconds(new_offset as i64);
                                    let seek_offset_secs = (target_time - ct).num_milliseconds() as f32 / 1000.0;
                                    self.seek_request = Some(seek_offset_secs);
                                }
                            }
                        }

                        ui.same_line();

                        // Zoom slider
                        let recording_duration_secs = {
                            let mut earliest = None::<DateTime<Utc>>;
                            let mut latest = None::<DateTime<Utc>>;
                            for s in self.series.values() {
                                if let Some((_, _, ts)) = s.data_points.first() {
                                    earliest = Some(earliest.map_or(*ts, |e: DateTime<Utc>| e.min(*ts)));
                                }
                                if let Some((_, _, ts)) = s.data_points.last() {
                                    latest = Some(latest.map_or(*ts, |l: DateTime<Utc>| l.max(*ts)));
                                }
                            }
                            match (earliest, latest) {
                                (Some(first), Some(last)) => (last - first).num_seconds() as f32,
                                _ => 60.0,
                            }
                        }.max(5.0);

                        self.log_slider_widget_full_width(ui, "##time_window_slider", 1.0, recording_duration_secs, window_width);
                    });

                    // Second row: shift secondary timestamps on the primary axis (same widget style as timeline)
                    if self.secondary_log_loaded {
                        if let (Some(data_start), Some(data_end)) = (self.data_start_time, self.data_end_time) {
                            ui.group(|| {
                                let primary_dur = ((data_end - data_start).num_seconds() as f32).max(5.0);
                                let mut sec_span = primary_dur;
                                for s in self.series.values().filter(|s| s.is_secondary) {
                                    if let (Some(a), Some(b)) = (s.data_points.first(), s.data_points.last()) {
                                        sec_span = sec_span.max((b.2 - a.2).num_seconds() as f32);
                                    }
                                }
                                let range_secs = (primary_dur + sec_span).max(120.0);
                                let half = range_secs / 2.0;
                                let pos = ((self.secondary_alignment_offset_secs + half) / range_secs).clamp(0.0, 1.0);
                                if let Some(new_pos) = self.offset_slider_widget(ui, "##offset_slider", pos, range_secs, timeline_width) {
                                    self.secondary_alignment_offset_secs = new_pos * range_secs - half;
                                }
                                ui.same_line();
                                ui.dummy([window_width, 14.0]);
                            });
                        }
                    }
                });
        }

        // Signal picker popup
        if self.show_signal_picker {
            self.render_signal_picker(ui);
        }

        // Empty state
        if self.series.is_empty() {
            ui.spacing();
            ui.text_wrapped("No signals charted. Click '+ Add Signal' to add signals from the cluster.");
            ui.spacing();
            return;
        }

        // Graph area
        let size = [ui.content_region_avail()[0], self.graph_height];
        let draw_list = ui.get_window_draw_list();
        let cursor_pos = ui.cursor_screen_pos();
        let pos_min = cursor_pos;
        let pos_max = [cursor_pos[0] + size[0], cursor_pos[1] + size[1]];

        draw_list.add_rect(pos_min, pos_max, [0.0, 0.0, 0.0, 1.0])
            .filled(true).rounding(4.0).build();

        // Determine time window - show sliding window around current time
        let window_duration = Duration::seconds(self.time_window_secs as i64);

        // Get the overall data range for boundary checking — use first()/last() since data is time-sorted
        let (data_start, data_end) = {
            let mut earliest = None::<DateTime<Utc>>;
            let mut latest = None::<DateTime<Utc>>;
            for s in self.series.values() {
                if let Some((_, _, ts)) = s.data_points.first() {
                    earliest = Some(earliest.map_or(*ts, |e: DateTime<Utc>| e.min(*ts)));
                }
                if let Some((_, _, ts)) = s.data_points.last() {
                    latest = Some(latest.map_or(*ts, |l: DateTime<Utc>| l.max(*ts)));
                }
            }
            match (earliest, latest) {
                (Some(first), Some(last)) => (first, last),
                _ => {
                    ui.dummy(size);
                    ui.text("No data");
                    return;
                }
            }
        };

        // Calculate display window centered on current_time (or start if no current time).
        // Snap time_start to a stable bucket grid to prevent peaks "dancing" when the window
        // slides during playback — without snapping, points near bucket boundaries flip between
        // adjacent pixel columns frame-to-frame.
        let (time_start, time_end) = if let Some(ct) = current_time {
            let half_window = Duration::seconds((self.time_window_secs / 2.0) as i64);
            let start = (ct - half_window).max(data_start);  // Clamp to data start
            let end = start + window_duration;  // End is always window_duration from start

            // Snap start to bucket grid: bucket_dt = window/width, align to reduce boundary flipping
            let chart_width = (pos_max[0] - pos_min[0]).max(1.0) as f64;
            let total_ms = (end - start).num_milliseconds() as f64;
            let bucket_dt_ms = total_ms / chart_width;
            if bucket_dt_ms > 0.01 {
                let offset_ms = (start - data_start).num_milliseconds() as f64;
                let snapped_offset_ms = (offset_ms / bucket_dt_ms).round() * bucket_dt_ms;
                let start_snapped = data_start + Duration::milliseconds(snapped_offset_ms as i64);
                let end_snapped = start_snapped + window_duration;
                (start_snapped.max(data_start), end_snapped)
            } else {
                (start, end)
            }
        } else {
            // No current time, show from the beginning
            let start = data_start;
            let end = start + window_duration;
            (start, end)
        };

        // Shared Y range: only for signals in shared_y_signals that are visible (2+ required)
        let shared_visible_count = self.series.iter()
            .filter(|(k, s)| s.visible && self.shared_y_signals.contains(*k))
            .count();
        let mut shared_min = f64::INFINITY;
        let mut shared_max = f64::NEG_INFINITY;
        if shared_visible_count >= 2 {
            for (key, series) in self.series.iter().filter(|(k, s)| s.visible && self.shared_y_signals.contains(*k)) {
                let align = self.secondary_align_duration(series.is_secondary);
                let (rw0, rw1) = raw_time_window_matching_primary_visible_range(time_start, time_end, align);
                let (min, max) = series.get_value_range_in_window(rw0, rw1);
                shared_min = shared_min.min(min);
                shared_max = shared_max.max(max);
            }
        }
        if shared_min == f64::INFINITY {
            shared_min = 0.0;
            shared_max = 1.0;
        }

        // Draw vertical grid lines (always)
        let grid_color = [0.5, 0.5, 0.5, 0.3];
        for i in 0..=10 {
            let x = pos_min[0] + (pos_max[0] - pos_min[0]) * (i as f32 / 10.0);
            draw_list.add_line([x, pos_min[1]], [x, pos_max[1]], grid_color).build();
        }

        if shared_visible_count >= 2 {
            self.draw_grid(&draw_list, pos_min, pos_max, shared_min, shared_max);
        }

        // Draw each visible series (min-max per-pixel decimation: preserves full vertical range at every pixel column)
        for (key, series) in self.series.iter() {
            if !series.visible {
                continue;
            }

            let align = self.secondary_align_duration(series.is_secondary);
            let (raw_start, raw_end) = raw_time_window_matching_primary_visible_range(time_start, time_end, align);
            let start_idx = series.data_points.partition_point(|(_, _, ts)| *ts < raw_start);
            let end_idx = series.data_points.partition_point(|(_, _, ts)| *ts <= raw_end);
            let window_points = &series.data_points[start_idx..end_idx];

            if window_points.len() < 2 {
                continue;
            }

            // Min-max decimation: envelope shows oscillation range, trend shows smooth average.
            // Downsample computes min/max in same pass — avoids extra get_value_range iteration.
            let (trend_points, envelope_lines, range_min, range_max) = self.downsample_minmax_to_screen(
                window_points,
                time_start,
                time_end,
                pos_min,
                pos_max,
                align,
            );

            let use_shared = self.shared_y_signals.contains(key) && shared_visible_count >= 2;
            let (min_val, max_val) = if use_shared {
                (shared_min, shared_max)
            } else {
                (range_min, range_max)
            };

            // Re-map trend/envelope y coords when shared axis (downsample used per-series range)
            let (trend_points, envelope_lines) = if use_shared {
                let remap_y = |y: f32| self.value_to_y(
                    self.y_to_value(y, range_min, range_max, pos_min, pos_max),
                    shared_min, shared_max, pos_min, pos_max
                );
                let trend: Vec<_> = trend_points.iter().map(|[x, y]| [*x, remap_y(*y)]).collect();
                let env: Vec<_> = envelope_lines.iter()
                    .map(|(x, y0, y1)| (*x, remap_y(*y0), remap_y(*y1)))
                    .collect();
                (trend, env)
            } else {
                (trend_points, envelope_lines)
            };

            // Draw min-max envelope as filled rects (behind the trend line).
            // One rect per pixel column: bright line = trend, transparent cloud = envelope.
            if !envelope_lines.is_empty() {
                let env_color = [series.color[0], series.color[1], series.color[2], series.color[3] * 0.4];
                draw_list.with_clip_rect(pos_min, pos_max, || {
                    for (x, y_min, y_max) in &envelope_lines {
                        let top = y_min.min(*y_max);
                        let bottom = y_min.max(*y_max);
                        // One pixel wide per column so cloud aligns with trend
                        draw_list.add_rect([*x - 0.5, top], [*x + 0.5, bottom], env_color)
                            .filled(true).build();
                    }
                });
            }

            // Draw smooth trend line on top
            if trend_points.len() >= 2 {
                draw_list.add_polyline(trend_points, series.color)
                    .thickness(2.0).build();
            }
        }

        // Loop start/end markers (dashed) while bounds are set; only when inside the visible window
        if let Some(t) = chart_loop_start {
            if t >= time_start && t <= time_end {
                let x = self.time_to_x(t, time_start, time_end, pos_min, pos_max);
                Self::draw_dashed_vertical_line(
                    &draw_list,
                    x,
                    pos_min[1],
                    pos_max[1],
                    [0.45, 0.82, 0.55, 0.5],
                    1.25,
                );
            }
        }
        if let Some(t) = chart_loop_end {
            if t >= time_start && t <= time_end {
                let x = self.time_to_x(t, time_start, time_end, pos_min, pos_max);
                Self::draw_dashed_vertical_line(
                    &draw_list,
                    x,
                    pos_min[1],
                    pos_max[1],
                    [0.62, 0.52, 0.92, 0.5],
                    1.25,
                );
            }
        }

        // Current time indicator - show at position within the full data range
        if let Some(ct) = current_time {
            if ct >= time_start && ct <= time_end {
                let x_pos = self.time_to_x(ct, time_start, time_end, pos_min, pos_max);
                draw_list.add_line([x_pos, pos_min[1]], [x_pos, pos_max[1]], [1.0, 1.0, 0.0, 0.8])
                    .thickness(2.0).build();
            }
        }

        // Time labels - show time position relative to data start
        let start_offset = (time_start - data_start).num_seconds() as f64;
        let end_offset = (time_end - data_start).num_seconds() as f64;
        draw_list.add_text([pos_min[0] + 5.0, pos_max[1] - 15.0], [0.6, 0.6, 0.6, 0.8],
            format!("{:.0}s", start_offset));
        draw_list.add_text([pos_max[0] - 45.0, pos_max[1] - 15.0], [0.6, 0.6, 0.6, 0.8],
            format!("{:.0}s", end_offset));

        // Draw signal-specific Y-axis labels on top (after all other drawing)
        if shared_visible_count < 2 {
            self.draw_signal_y_labels(&draw_list, pos_min, pos_max, time_start, time_end);
        }

        // Reserve space for the chart
        ui.dummy(size);

        // Handle chart scrubbing - check if mouse is in the chart area
        // Skip interaction when a toolbar popup is open (clicks would scrub instead of toggling)
        let shared_y_popup_open = chart_toolbar_popup_open();
        let mouse_pos = ui.io().mouse_pos;
        let is_in_chart = mouse_pos[0] >= pos_min[0] && mouse_pos[0] <= pos_max[0] &&
                          mouse_pos[1] >= pos_min[1] && mouse_pos[1] <= pos_max[1];

        // Draw preview dashed line and value labels when hovering over chart
        if is_in_chart {
            let preview_x = mouse_pos[0];
            let preview_color = [1.0, 1.0, 1.0, 0.4];  // White with low opacity

            // Compute time at mouse x for value lookup
            let rel_x = (mouse_pos[0] - pos_min[0]) / (pos_max[0] - pos_min[0]).max(0.001);
            let rel_x = rel_x.clamp(0.0, 1.0);
            let window_duration_ms = (time_end - time_start).num_milliseconds() as f64;
            let mouse_time = time_start + Duration::milliseconds((rel_x as f64 * window_duration_ms) as i64);

            // Draw dashed line (simulate with short segments)
            let dash_size = 4.0;
            let gap_size = 4.0;
            let mut y = pos_min[1];
            while y < pos_max[1] {
                let segment_end = (y + dash_size).min(pos_max[1]);
                draw_list.add_line([preview_x, y], [preview_x, segment_end], preview_color)
                    .thickness(1.0).build();
                y = segment_end + gap_size;
            }

            // Draw value at intersection for each visible signal (color-coordinated)
            // Collect labels first, then resolve overlaps before drawing
            let label_offset = 6.0;
            const LABEL_PAD_Y: f32 = 6.0;
            const LABEL_HEIGHT: f32 = 14.0;  // 6 + 8

            let mut labels: Vec<(f64, f32, String, [f32; 4], f32)> = Vec::new();
            for (key, series) in self.series.iter().filter(|(_, s)| s.visible) {
                let align = self.secondary_align_duration(series.is_secondary);
                if let Some(value) = series.get_value_at_primary_time(mouse_time, align) {
                    let use_shared = self.shared_y_signals.contains(key) && shared_visible_count >= 2;
                    let (min_val, max_val) = if use_shared {
                        (shared_min, shared_max)
                    } else {
                        {
                            let (rw0, rw1) = raw_time_window_matching_primary_visible_range(time_start, time_end, align);
                            series.get_value_range_in_window(rw0, rw1)
                        }
                    };
                    let y_pos = self.value_to_y(value, min_val, max_val, pos_min, pos_max);
                    let label = format!("{:.1}", value);
                    let text_w = label.len() as f32 * 7.0;
                    labels.push((value, y_pos, label, series.color, text_w));
                }
            }

            // Sort by y_pos so we process top-to-bottom
            labels.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));

            // Resolve overlaps: adjust y so labels don't overlap, keep within chart bounds
            let mut placed: Vec<(f32, f32)> = Vec::new();
            for (_, y_center, _, _, _text_w) in labels.iter_mut() {
                let mut adjusted = *y_center;
                let y_min = pos_min[1] + LABEL_PAD_Y;
                let y_max = pos_max[1] - 8.0;

                for _ in 0..32 {
                    let top = adjusted - LABEL_PAD_Y;
                    let bottom = adjusted + 8.0;
                    let overlaps = placed.iter().any(|(p_top, p_bottom)| {
                        top < *p_bottom && bottom > *p_top
                    });
                    if !overlaps {
                        break;
                    }
                    let space_above = top - pos_min[1];
                    let space_below = pos_max[1] - bottom;
                    if space_above >= LABEL_HEIGHT {
                        adjusted -= LABEL_HEIGHT;
                    } else if space_below >= LABEL_HEIGHT {
                        adjusted += LABEL_HEIGHT;
                    } else {
                        if space_above >= space_below {
                            adjusted -= 2.0;
                        } else {
                            adjusted += 2.0;
                        }
                    }
                    adjusted = adjusted.clamp(y_min, y_max);
                }

                let top = adjusted - LABEL_PAD_Y;
                let bottom = adjusted + 8.0;
                placed.push((top, bottom));
                *y_center = adjusted;
            }

            // Draw labels at resolved positions
            for (_, y_pos, label, color, text_w) in &labels {
                let text_x = if preview_x + label_offset + text_w < pos_max[0] - 5.0 {
                    preview_x + label_offset
                } else {
                    preview_x - label_offset - text_w
                };
                let top = y_pos - LABEL_PAD_Y;
                let left = text_x - 2.0;
                let right = text_x + text_w + 2.0;
                let bottom = y_pos + 8.0;

                draw_list.add_rect(
                    [left, top],
                    [right, bottom],
                    [0.1, 0.1, 0.1, 0.9]
                ).filled(true).rounding(2.0).build();
                draw_list.add_text([text_x, top], *color, label);
            }

            // Handle click-to-seek - move yellow line to where the dotted line is
            // Skip when Shared Y popup is open (clicks on checkboxes would scrub)
            if !shared_y_popup_open && ui.is_mouse_clicked(imgui::MouseButton::Left) {
                if let Some(ct) = current_time {
                    // Calculate relative offset from current time (yellow line) to mouse position
                    let seek_offset_secs = (mouse_time - ct).num_milliseconds() as f32 / 1000.0;
                    self.seek_request = Some(seek_offset_secs);
                }
            }
        }

        // Legend (always shown)
        self.draw_legend(ui, current_time, time_start, time_end, dbc);
    }

    fn render_signal_picker(&mut self, ui: &Ui) {
        ui.separator();
        ui.text("Add Signal:");
        ui.same_line();

        // Filter input
        let _ = ui.input_text("##filter", &mut self.signal_filter)
            .hint("Filter signals...")
            .build();

        ui.indent();
        let filter_lower = self.signal_filter.to_lowercase();

        // Collect signals to add (can't add while iterating); bool = secondary recording
        let mut to_add: Vec<(SignalInfo, bool)> = Vec::new();
        let mut to_remove: Vec<String> = Vec::new();

        for (idx, signal) in self.available_signals.iter().enumerate() {
            if !filter_lower.is_empty() {
                let name_lower = signal.name.to_lowercase();
                let msg_lower = signal.msg_name.to_lowercase();
                if !name_lower.contains(&filter_lower) && !msg_lower.contains(&filter_lower) {
                    continue;
                }
            }

            let _id = ui.push_id_int(idx as i32 * 2);
            let pk = signal.key();
            let is_primary = self.has_signal(&pk);
            let label_p = if is_primary { "[x] A" } else { "[ ] A" };
            if ui.small_button(label_p) {
                if is_primary {
                    to_remove.push(pk);
                } else {
                    to_add.push((signal.clone(), false));
                }
            }
            ui.same_line();
            if self.secondary_log_loaded {
                let sk = signal.key_secondary();
                let is_sec = self.has_signal(&sk);
                let label_s = if is_sec { "[x] B" } else { "[ ] B" };
                if ui.small_button(label_s) {
                    if is_sec {
                        to_remove.push(sk);
                    } else {
                        to_add.push((signal.clone(), true));
                    }
                }
                ui.same_line();
            }
            ui.text_colored([0.6, 0.8, 1.0, 1.0], &signal.name);
            ui.same_line();
            ui.text_colored([0.5, 0.5, 0.5, 1.0], format!("({})", signal.msg_name));
        }

        // Apply changes after iteration
        for (info, secondary) in to_add {
            if secondary {
                self.add_signal_secondary(&info);
            } else {
                self.add_signal(&info);
            }
        }
        for key in to_remove {
            self.remove_signal(&key);
        }

        ui.unindent();
        ui.separator();
    }

    fn draw_grid(&self, draw_list: &imgui::DrawListMut, pos_min: [f32; 2], pos_max: [f32; 2], min_val: f64, max_val: f64) {
        let grid_color = [0.5, 0.5, 0.5, 0.3];
        for i in 0..=5 {
            let y = pos_min[1] + (pos_max[1] - pos_min[1]) * (i as f32 / 5.0);
            draw_list.add_line([pos_min[0], y], [pos_max[0], y], grid_color).build();

            let value = max_val - (max_val - min_val) * (i as f64 / 5.0);
            draw_list.add_text([pos_min[0] + 5.0, y + 2.0], [0.7, 0.7, 0.7, 0.8], format!("{:.1}", value));
        }

        for i in 0..=10 {
            let x = pos_min[0] + (pos_max[0] - pos_min[0]) * (i as f32 / 10.0);
            draw_list.add_line([x, pos_min[1]], [x, pos_max[1]], grid_color).build();
        }
    }

    /// Draw Y-axis labels for each signal when not using shared Y axis
    /// Labels are positioned horizontally at the top of the chart: max on top, min below, each in its signal's color
    fn draw_signal_y_labels(&self, draw_list: &imgui::DrawListMut, pos_min: [f32; 2], pos_max: [f32; 2],
                              time_start: DateTime<Utc>, time_end: DateTime<Utc>) {
        // Collect series data first to avoid borrow issues
        let series_data: Vec<(String, [f32; 4], f64, f64)> = self.series.values()
            .filter(|s| s.visible)
            .map(|s| {
                let align = self.secondary_align_duration(s.is_secondary);
                let (rw0, rw1) = raw_time_window_matching_primary_visible_range(time_start, time_end, align);
                let (min_val, max_val) = s.get_value_range_in_window(rw0, rw1);
                (s.name.clone(), s.color, min_val, max_val)
            })
            .collect();

        if series_data.is_empty() {
            return;
        }

        // Position labels horizontally at the top of the chart
        let start_x = pos_min[0] + 5.0;
        let y_max = pos_min[1] + 4.0;   // Max values row
        let y_min = y_max + 14.0;       // Min values row, below max
        let label_spacing = 2.0;         // Small gap between labels
        let text_height = 14.0;         // Approximate text height per row

        // First pass: calculate total width needed (max of max/min label widths per signal)
        let mut total_width = 0.0;
        for (_name, _color, min_val, max_val) in &series_data {
            let max_label = format!("{:.1}", max_val);
            let min_label = format!("{:.1}", min_val);
            let width = (max_label.len().max(min_label.len()) as f32 * 7.0) + label_spacing;
            total_width += width;
        }

        // Draw semi-transparent gray background behind all labels (covers both rows)
        let bg_color = [0.1, 0.1, 0.1, 0.9];  // Dark gray with 90% opacity
        let bg_padding = 3.0;
        draw_list.add_rect(
            [start_x - bg_padding, y_max - bg_padding],
            [start_x + total_width + bg_padding, y_min + text_height + bg_padding],
            bg_color
        ).filled(true).rounding(3.0).build();

        // Draw max labels on top row, min labels on bottom row
        let mut x_pos = start_x;
        for (_name, color, min_val, max_val) in &series_data {
            let max_label = format!("{:.1}", max_val);
            let min_label = format!("{:.1}", min_val);
            let text_width = max_label.len().max(min_label.len()) as f32 * 7.0;

            draw_list.add_text([x_pos, y_max], *color, max_label);
            draw_list.add_text([x_pos, y_min], *color, min_label);

            x_pos += text_width + label_spacing;
        }
    }

    /// Custom logarithmic slider widget
    /// Shows actual time value inside the slider with logarithmic scaling
    fn log_slider_widget(&mut self, ui: &Ui, label: &str, min: f32, max: f32) -> bool {
        let id = ui.push_id(label);
        let draw_list = ui.get_window_draw_list();
        let style = ui.clone_style();
        let cursor_pos = ui.cursor_screen_pos();

        // Slider dimensions
        let height = 14.0;
        let width = ui.content_region_avail()[0] - 45.0;
        let grab_size = 12.0;

        // Calculate logarithmic position (0-1) from current value
        let log_min = min.ln();
        let log_max = max.ln();
        let log_range = log_max - log_min;
        let log_value = self.time_window_secs.ln();
        let mut pos = ((log_value - log_min) / log_range).clamp(0.0, 1.0);

        // Background
        let bg_min = cursor_pos;
        let bg_max = [cursor_pos[0] + width, cursor_pos[1] + height];
        let bg_color = style.colors[imgui::StyleColor::FrameBg as usize];
        draw_list.add_rect(bg_min, bg_max, bg_color).filled(true).rounding(4.0).build();
        draw_list.add_rect(bg_min, bg_max, style.colors[imgui::StyleColor::Border as usize])
            .rounding(4.0).build();

        // Grab position
        let grab_x = bg_min[0] + pos * (bg_max[0] - bg_min[0]);
        let grab_min = [grab_x - grab_size / 2.0, bg_min[1] + 2.0];
        let grab_max = [grab_x + grab_size / 2.0, bg_max[1] - 2.0];

        // Check interaction state
        let mouse_pos = ui.io().mouse_pos;
        let is_hovered = mouse_pos[0] >= bg_min[0] && mouse_pos[0] <= bg_max[0] &&
                          mouse_pos[1] >= bg_min[1] && mouse_pos[1] <= bg_max[1];
        let is_clicked = is_hovered && ui.is_mouse_clicked(MouseButton::Left);
        let mouse_down = ui.is_mouse_down(MouseButton::Left);
        let mouse_released = ui.is_mouse_released(MouseButton::Left);

        // Update dragging state
        if is_clicked {
            self.slider_dragging = true;
        } else if mouse_released {
            self.slider_dragging = false;
        }

        // Active if currently being dragged
        let is_active = self.slider_dragging;

        // Grab color
        let grab_color = if is_active {
            style.colors[imgui::StyleColor::SliderGrabActive as usize]
        } else if is_hovered {
            style.colors[imgui::StyleColor::SliderGrab as usize]
        } else {
            style.colors[imgui::StyleColor::SliderGrab as usize]
        };

        draw_list.add_rect(grab_min, grab_max, grab_color).filled(true).rounding(2.0).build();

        // Handle interaction - respond while dragging (mouse held after click)
        let mut changed = false;
        if is_active {
            let rel_x = (mouse_pos[0] - bg_min[0]) / (bg_max[0] - bg_min[0]).max(0.001);
            pos = rel_x.clamp(0.0, 1.0);
            let new_log_value = log_min + pos * log_range;
            self.time_window_secs = new_log_value.exp();
            changed = true;
        }

        // Draw value text inside the slider (at the right side)
        let value_text = format!("{}s", self.time_window_secs.round() as i32);
        let text_color = style.colors[imgui::StyleColor::Text as usize];
        let text_x = bg_max[0] - value_text.len() as f32 * 7.0 - 8.0;
        let text_y = bg_min[1] + 1.0;
        draw_list.add_text([text_x, text_y], text_color, &value_text);

        // Reserve space
        ui.dummy([width, height]);

        id.pop();
        changed
    }

    /// Custom timeline slider widget with full width and time label inside
    /// Returns the new position (0-1) if changed, None otherwise
    fn timeline_slider_widget(
        &mut self,
        ui: &Ui,
        label: &str,
        current_pos: f32,
        total_duration_secs: f32,
        width: f32,
        data_start: DateTime<Utc>,
        chart_loop_start: Option<DateTime<Utc>>,
        chart_loop_end: Option<DateTime<Utc>>,
        chart_loop_enabled: bool,
    ) -> Option<f32> {
        let id = ui.push_id(label);
        let draw_list = ui.get_window_draw_list();
        let style = ui.clone_style();
        let cursor_pos = ui.cursor_screen_pos();

        // Slider dimensions
        let height = 14.0;
        let grab_size = 12.0;

        // Background
        let bg_min = cursor_pos;
        let bg_max = [cursor_pos[0] + width, cursor_pos[1] + height];
        let bg_color = style.colors[imgui::StyleColor::FrameBg as usize];
        draw_list.add_rect(bg_min, bg_max, bg_color).filled(true).rounding(4.0).build();
        draw_list.add_rect(bg_min, bg_max, style.colors[imgui::StyleColor::Border as usize])
            .rounding(4.0).build();

        if let (Some(ls), Some(le)) = (chart_loop_start, chart_loop_end) {
            if ls < le {
                let denom_ms = (total_duration_secs * 1000.0).max(1.0);
                let t0 = ((ls - data_start).num_milliseconds() as f32 / denom_ms).clamp(0.0, 1.0);
                let t1 = ((le - data_start).num_milliseconds() as f32 / denom_ms).clamp(0.0, 1.0);
                let x0 = bg_min[0] + t0 * (bg_max[0] - bg_min[0]);
                let x1 = bg_min[0] + t1 * (bg_max[0] - bg_min[0]);
                let col = if chart_loop_enabled {
                    [0.45, 0.35, 0.65, 0.5]
                } else {
                    [0.4, 0.4, 0.45, 0.28]
                };
                draw_list
                    .add_rect([x0, bg_min[1]], [x1, bg_max[1]], col)
                    .filled(true)
                    .rounding(2.0)
                    .build();
            }
        }

        // Calculate grab position
        let grab_x = bg_min[0] + current_pos * (bg_max[0] - bg_min[0]);
        let grab_min = [grab_x - grab_size / 2.0, bg_min[1] + 2.0];
        let grab_max = [grab_x + grab_size / 2.0, bg_max[1] - 2.0];

        // Reserve space (using dummy, but we'll track mouse state manually)
        ui.dummy([width, height]);

        // Get mouse state - skip when a toolbar popup is open
        let shared_y_popup_open = chart_toolbar_popup_open();
        let mouse_pos = ui.io().mouse_pos;
        let is_hovered = mouse_pos[0] >= bg_min[0] && mouse_pos[0] <= bg_max[0] &&
                          mouse_pos[1] >= bg_min[1] && mouse_pos[1] <= bg_max[1];
        let is_mouse_clicked = ui.is_mouse_clicked(imgui::MouseButton::Left);
        let is_mouse_released = ui.is_mouse_released(imgui::MouseButton::Left);

        // Update dragging state (works even when mouse is outside)
        if !shared_y_popup_open && is_mouse_clicked && is_hovered {
            self.timeline_dragging = true;
        }
        if is_mouse_released || shared_y_popup_open {
            self.timeline_dragging = false;
        }

        let is_active = self.timeline_dragging && !shared_y_popup_open;

        // Grab color
        let grab_color = if is_active {
            style.colors[imgui::StyleColor::SliderGrabActive as usize]
        } else if is_hovered {
            style.colors[imgui::StyleColor::SliderGrab as usize]
        } else {
            style.colors[imgui::StyleColor::SliderGrab as usize]
        };

        draw_list.add_rect(grab_min, grab_max, grab_color).filled(true).rounding(2.0).build();

        // Handle interaction - work even when dragging outside the slider area
        let mut new_pos = current_pos;
        let mut changed = false;
        if is_active {
            // Calculate position based on mouse X, clamped to slider width
            let rel_x = (mouse_pos[0] - bg_min[0]) / (bg_max[0] - bg_min[0]).max(0.001);
            new_pos = rel_x.clamp(0.0, 1.0);
            if (new_pos - current_pos).abs() > 0.001 {
                changed = true;
            }
        }

        // Faded label on the left
        let label_text = "Timeline";
        let mut label_color = style.colors[imgui::StyleColor::Text as usize];
        label_color[3] *= 0.45;
        draw_list.add_text([bg_min[0] + 6.0, bg_min[1] + 1.0], label_color, label_text);

        // Draw value text inside the slider (at the right side) - show current time in seconds
        let current_seconds = current_pos * total_duration_secs;
        let value_text = format!("{:.0}s", current_seconds);
        let text_color = style.colors[imgui::StyleColor::Text as usize];
        let text_x = bg_max[0] - value_text.len() as f32 * 7.0 - 8.0;
        let text_y = bg_min[1] + 1.0;
        draw_list.add_text([text_x, text_y], text_color, &value_text);

        id.pop();
        if changed { Some(new_pos) } else { None }
    }

    /// Same layout as the main timeline scrubber: maps 0–1 to alignment offset in `[-range_secs/2, +range_secs/2]`.
    fn offset_slider_widget(&mut self, ui: &Ui, label: &str, current_pos: f32, range_secs: f32, width: f32) -> Option<f32> {
        let id = ui.push_id(label);
        let draw_list = ui.get_window_draw_list();
        let style = ui.clone_style();
        let cursor_pos = ui.cursor_screen_pos();

        let height = 14.0;
        let grab_size = 12.0;

        let bg_min = cursor_pos;
        let bg_max = [cursor_pos[0] + width, cursor_pos[1] + height];
        let bg_color = style.colors[imgui::StyleColor::FrameBg as usize];
        draw_list.add_rect(bg_min, bg_max, bg_color).filled(true).rounding(4.0).build();
        draw_list.add_rect(bg_min, bg_max, style.colors[imgui::StyleColor::Border as usize])
            .rounding(4.0).build();

        let grab_x = bg_min[0] + current_pos * (bg_max[0] - bg_min[0]);
        let grab_min = [grab_x - grab_size / 2.0, bg_min[1] + 2.0];
        let grab_max = [grab_x + grab_size / 2.0, bg_max[1] - 2.0];

        ui.dummy([width, height]);

        let shared_y_popup_open = chart_toolbar_popup_open();
        let mouse_pos = ui.io().mouse_pos;
        let is_hovered = mouse_pos[0] >= bg_min[0] && mouse_pos[0] <= bg_max[0] &&
                          mouse_pos[1] >= bg_min[1] && mouse_pos[1] <= bg_max[1];
        let is_mouse_clicked = ui.is_mouse_clicked(imgui::MouseButton::Left);
        let is_mouse_released = ui.is_mouse_released(imgui::MouseButton::Left);

        if !shared_y_popup_open && is_mouse_clicked && is_hovered {
            self.offset_slider_dragging = true;
        }
        if is_mouse_released || shared_y_popup_open {
            self.offset_slider_dragging = false;
        }

        let is_active = self.offset_slider_dragging && !shared_y_popup_open;

        let grab_color = if is_active {
            style.colors[imgui::StyleColor::SliderGrabActive as usize]
        } else if is_hovered {
            style.colors[imgui::StyleColor::SliderGrab as usize]
        } else {
            style.colors[imgui::StyleColor::SliderGrab as usize]
        };

        draw_list.add_rect(grab_min, grab_max, grab_color).filled(true).rounding(2.0).build();

        let mut new_pos = current_pos;
        let mut changed = false;
        if is_active {
            let rel_x = (mouse_pos[0] - bg_min[0]) / (bg_max[0] - bg_min[0]).max(0.001);
            new_pos = rel_x.clamp(0.0, 1.0);
            if (new_pos - current_pos).abs() > 0.001 {
                changed = true;
            }
        }

        let half = range_secs / 2.0;
        let offset_secs = current_pos * range_secs - half;
        let mut label_color = style.colors[imgui::StyleColor::Text as usize];
        label_color[3] *= 0.45;
        draw_list.add_text([bg_min[0] + 6.0, bg_min[1] + 1.0], label_color, "Offset B");

        let value_text = format!("{:+.1}s", offset_secs);
        let text_color = style.colors[imgui::StyleColor::Text as usize];
        let text_x = bg_max[0] - value_text.len() as f32 * 7.0 - 8.0;
        let text_y = bg_min[1] + 1.0;
        draw_list.add_text([text_x, text_y], text_color, &value_text);

        id.pop();
        if changed { Some(new_pos) } else { None }
    }

    /// Custom logarithmic slider widget with explicit width
    /// Shows actual time value inside the slider with logarithmic scaling
    fn log_slider_widget_full_width(&mut self, ui: &Ui, label: &str, min: f32, max: f32, width: f32) -> bool {
        let id = ui.push_id(label);
        let draw_list = ui.get_window_draw_list();
        let style = ui.clone_style();
        let cursor_pos = ui.cursor_screen_pos();

        // Slider dimensions
        let height = 14.0;
        let grab_size = 12.0;

        // Calculate logarithmic position (0-1) from current value
        let log_min = min.ln();
        let log_max = max.ln();
        let log_range = log_max - log_min;
        let log_value = self.time_window_secs.ln();
        let mut pos = ((log_value - log_min) / log_range).clamp(0.0, 1.0);

        // Background
        let bg_min = cursor_pos;
        let bg_max = [cursor_pos[0] + width, cursor_pos[1] + height];
        let bg_color = style.colors[imgui::StyleColor::FrameBg as usize];
        draw_list.add_rect(bg_min, bg_max, bg_color).filled(true).rounding(4.0).build();
        draw_list.add_rect(bg_min, bg_max, style.colors[imgui::StyleColor::Border as usize])
            .rounding(4.0).build();

        // Grab position
        let grab_x = bg_min[0] + pos * (bg_max[0] - bg_min[0]);
        let grab_min = [grab_x - grab_size / 2.0, bg_min[1] + 2.0];
        let grab_max = [grab_x + grab_size / 2.0, bg_max[1] - 2.0];

        // Check interaction state - skip when a toolbar popup is open (prevents zoom reset on checkbox click)
        let shared_y_popup_open = chart_toolbar_popup_open();
        let mouse_pos = ui.io().mouse_pos;
        let is_hovered = mouse_pos[0] >= bg_min[0] && mouse_pos[0] <= bg_max[0] &&
                          mouse_pos[1] >= bg_min[1] && mouse_pos[1] <= bg_max[1];
        let is_clicked = !shared_y_popup_open && is_hovered && ui.is_mouse_clicked(MouseButton::Left);
        let mouse_released = ui.is_mouse_released(MouseButton::Left);

        // Update dragging state
        if is_clicked {
            self.slider_dragging = true;
        } else if mouse_released || shared_y_popup_open {
            self.slider_dragging = false;
        }

        // Active if currently being dragged (and popup not open)
        let is_active = self.slider_dragging && !shared_y_popup_open;

        // Grab color
        let grab_color = if is_active {
            style.colors[imgui::StyleColor::SliderGrabActive as usize]
        } else if is_hovered {
            style.colors[imgui::StyleColor::SliderGrab as usize]
        } else {
            style.colors[imgui::StyleColor::SliderGrab as usize]
        };

        draw_list.add_rect(grab_min, grab_max, grab_color).filled(true).rounding(2.0).build();

        // Handle interaction - respond while dragging (mouse held after click)
        let mut changed = false;
        if is_active {
            let rel_x = (mouse_pos[0] - bg_min[0]) / (bg_max[0] - bg_min[0]).max(0.001);
            pos = rel_x.clamp(0.0, 1.0);
            let new_log_value = log_min + pos * log_range;
            self.time_window_secs = new_log_value.exp();
            changed = true;
        }

        // Faded label on the left
        let label_text = "Window";
        let mut label_color = style.colors[imgui::StyleColor::Text as usize];
        label_color[3] *= 0.45;
        draw_list.add_text([bg_min[0] + 6.0, bg_min[1] + 1.0], label_color, label_text);

        // Draw value text inside the slider (at the right side)
        let value_text = format!("{}s", self.time_window_secs.round() as i32);
        let text_color = style.colors[imgui::StyleColor::Text as usize];
        let text_x = bg_max[0] - value_text.len() as f32 * 7.0 - 8.0;
        let text_y = bg_min[1] + 1.0;
        draw_list.add_text([text_x, text_y], text_color, &value_text);

        // Reserve space
        ui.dummy([width, height]);

        id.pop();
        changed
    }

    fn draw_legend(
        &mut self,
        ui: &Ui,
        current_time: Option<DateTime<Utc>>,
        _time_start: DateTime<Utc>,
        _time_end: DateTime<Utc>,
        dbc: Option<&ClusterFile>,
    ) {
        ui.separator();
        ui.text("Signals:");

        // Collect changes to apply after iteration
        let mut visibility_changes: Vec<(String, bool)> = Vec::new();
        let mut color_changes: Vec<(String, [f32; 4])> = Vec::new();
        let mut to_remove: Vec<String> = Vec::new();
        let mut legend_click_toggle: Vec<String> = Vec::new();
        let mut legend_stale_dbc_clear: Vec<String> = Vec::new();
        let series_names: Vec<String> = self.series.keys().cloned().collect();

        for (idx, name) in series_names.iter().enumerate() {
            if let Some(series) = self.series.get(name) {
                ui.same_line();
                ui.group(|| {
                    let _row_id = ui.push_id(name.as_str());

                    let others: Vec<[f32; 4]> = series_names
                        .iter()
                        .filter(|n| *n != name)
                        .filter_map(|n| self.series.get(n).map(|s| s.color))
                        .collect();

                    let swatch_clicked = ui
                        .color_button_config("##swatch", series.color)
                        .flags(ColorEditFlags::NO_PICKER | ColorEditFlags::NO_ALPHA | ColorEditFlags::NO_TOOLTIP)
                        .build();
                    if swatch_clicked {
                        color_changes.push((
                            name.clone(),
                            Self::cycle_series_swatch_color(series.color, &others),
                        ));
                    }
                    ui.same_line();

                    let mut visible = series.visible;
                    let _id = ui.push_id_int(idx as i32);
                    let label = if series.is_secondary {
                        format!("{} (B)", series.name)
                    } else {
                        series.name.clone()
                    };
                    if ui.checkbox(&label, &mut visible) {
                        visibility_changes.push((name.clone(), visible));
                    }

                    ui.same_line();

                    // X button to remove
                    if ui.small_button("x") {
                        to_remove.push(name.clone());
                    }

                    // One live value: gray = interpolated physical; click toggles blue = DBC decoded (bit viz style)
                    if let Some(ct) = current_time {
                        let align = self.secondary_align_duration(series.is_secondary);
                        if let Some((phys, raw)) = series.get_value_and_raw_at_primary_time(ct, align) {
                            let mut show_cluster = self.legend_value_show_cluster.contains(name);
                            let dbc_label = dbc.and_then(|d| {
                                dbc_decoded_label_like_bitviz(d, series.msg_id, &series.name, raw)
                            });
                            if show_cluster && dbc_label.is_none() {
                                legend_stale_dbc_clear.push(name.clone());
                                show_cluster = false;
                            }
                            let (display, color): (String, [f32; 4]) = if show_cluster {
                                let text = dbc_label
                                    .clone()
                                    .unwrap_or_else(|| format!("{:.4}", phys));
                                (text, [0.45, 0.9, 1.0, 1.0])
                            } else {
                                (format!("{:.4}", phys), [0.65, 0.65, 0.65, 1.0])
                            };

                            if dbc_label.is_some() {
                                // Stable ## id so the label can change every frame without breaking clicks
                                let id_label = format!("{}##legendval_{}", display, name);
                                // Width must be explicit: default 0 uses all remaining line width (huge hover rect)
                                let text_w = ui.calc_text_size(&display)[0];
                                let _text_style =
                                    ui.push_style_color(imgui::StyleColor::Text, color);
                                // Selectable uses Header colors for hover; keep hit target without a tint bar
                                let _hdr = ui.push_style_color(imgui::StyleColor::Header, [0.0; 4]);
                                let _hdr_hov =
                                    ui.push_style_color(imgui::StyleColor::HeaderHovered, [0.0; 4]);
                                let _hdr_act =
                                    ui.push_style_color(imgui::StyleColor::HeaderActive, [0.0; 4]);
                                let clicked = ui
                                    .selectable_config(&id_label)
                                    .selected(false)
                                    .flags(SelectableFlags::ALLOW_ITEM_OVERLAP)
                                    .size([text_w + 6.0, 0.0])
                                    .build();
                                drop(_hdr_act);
                                drop(_hdr_hov);
                                drop(_hdr);
                                drop(_text_style);
                                if clicked {
                                    legend_click_toggle.push(name.clone());
                                }
                            } else {
                                ui.text_colored(color, &display);
                            }
                        }
                    }
                });
            }
        }

        // Apply changes after iteration
        for name in legend_stale_dbc_clear {
            self.legend_value_show_cluster.remove(&name);
        }
        for name in legend_click_toggle {
            if self.legend_value_show_cluster.contains(&name) {
                self.legend_value_show_cluster.remove(&name);
            } else {
                self.legend_value_show_cluster.insert(name);
            }
        }
        for (name, new_color) in color_changes {
            if let Some(s) = self.series.get_mut(&name) {
                s.color = new_color;
            }
        }
        for (name, visible) in visibility_changes {
            if let Some(s) = self.series.get_mut(&name) {
                s.visible = visible;
            }
        }
        for name in to_remove {
            self.remove_signal(&name);
        }
    }

    /// Max decimation columns — caps GPU draw calls when zoomed out.
    /// Chart width can exceed 1000px; capping reduces rects/polylines per series.
    const MAX_DECIMATION_COLUMNS: usize = 384;

    /// Points-per-pixel threshold above which we skip the envelope (LOD).
    /// When zoomed way out, envelope is often a solid block; trend line alone is sufficient.
    const ENVELOPE_SKIP_POINTS_PER_PIXEL: f64 = 12.0;

    /// Min-max per-pixel-column decimation with two-pass output.
    /// Returns (trend_polyline, envelope_lines, range_min, range_max).
    /// Computes min/max in the same pass as bucketing — avoids extra iteration.
    ///
    /// `alignment_offset`: added to each raw timestamp to get the chart (primary) axis time (`raw_to_primary_axis_time`);
    /// use `Duration::zero()` for primary series.
    fn downsample_minmax_to_screen(
        &self,
        points: &[(f64, i64, DateTime<Utc>)],
        time_start: DateTime<Utc>,
        time_end: DateTime<Utc>,
        pos_min: [f32; 2],
        pos_max: [f32; 2],
        alignment_offset: Duration,
    ) -> (Vec<[f32; 2]>, Vec<(f32, f32, f32)>, f64, f64) {
        let n = points.len();
        if n == 0 {
            return (vec![], vec![], 0.0, 1.0);
        }

        let raw_width = (pos_max[0] - pos_min[0]).ceil() as usize;
        if raw_width == 0 {
            return (vec![], vec![], 0.0, 1.0);
        }

        // Cap decimation columns to reduce GPU load (rects + polyline vertices).
        let width = raw_width.min(Self::MAX_DECIMATION_COLUMNS);
        let points_per_pixel = n as f64 / width as f64;

        // Sparse case: no decimation, compute min/max in same pass
        if n <= width / 2 {
            let (min_val, max_val) = points.iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(min, max), (v, _, _)| {
                    (min.min(*v), max.max(*v))
                });
            let (min_val, max_val) = if min_val == f64::INFINITY {
                (0.0, 1.0)
            } else {
                (min_val, max_val)
            };
            let round_to_pixel = |v: f32| (v * 2.0).round() / 2.0;
            let trend = points.iter()
                .map(|(v, _, t)| {
                    let t_axis = raw_to_primary_axis_time(*t, alignment_offset);
                    let x = round_to_pixel(self.time_to_x(t_axis, time_start, time_end, pos_min, pos_max));
                    let y = round_to_pixel(self.value_to_y(*v, min_val, max_val, pos_min, pos_max));
                    [x, y]
                })
                .collect();
            return (trend, vec![], min_val, max_val);
        }

        let total_duration_ms = (time_end - time_start).num_milliseconds() as f64;
        if total_duration_ms <= 0.0 {
            return (vec![], vec![], 0.0, 1.0);
        }

        // Per-pixel-column bucket: tracks min/max/sum for envelope + average trend
        struct Bucket {
            min: f64,
            max: f64,
            sum: f64,
            count: usize,
        }

        // Assign every data point to its pixel column bucket
        let mut buckets: Vec<Option<Bucket>> = (0..width).map(|_| None).collect();

        for (v, _, t) in points.iter() {
            let t_axis = raw_to_primary_axis_time(*t, alignment_offset);
            let elapsed_ms = (t_axis - time_start).num_milliseconds() as f64;
            let frac = elapsed_ms / total_duration_ms;
            let px = ((frac * width as f64).floor() as usize).min(width - 1);

            match &mut buckets[px] {
                None => {
                    buckets[px] = Some(Bucket {
                        min: *v,
                        max: *v,
                        sum: *v,
                        count: 1,
                    });
                }
                Some(b) => {
                    if *v < b.min { b.min = *v; }
                    if *v > b.max { b.max = *v; }
                    b.sum += *v;
                    b.count += 1;
                }
            }
        }

        // Derive overall min/max from buckets (no extra iteration over points)
        let (min_val, max_val) = buckets.iter()
            .filter_map(|b| b.as_ref())
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(min, max), b| {
                (min.min(b.min), max.max(b.max))
            });
        let (min_val, max_val) = if min_val == f64::INFINITY {
            (0.0, 1.0)
        } else {
            (min_val, max_val)
        };

        let round_to_pixel = |v: f32| (v * 2.0).round() / 2.0;

        let mut trend: Vec<[f32; 2]> = Vec::with_capacity(width);
        let mut envelope: Vec<(f32, f32, f32)> = Vec::with_capacity(width);

        let chart_width = pos_max[0] - pos_min[0];
        let col_width = chart_width / width as f32;
        let mut last_avg = None::<f64>;
        for (px, bucket) in buckets.iter().enumerate() {
            let x = round_to_pixel(pos_min[0] + (px as f32 + 0.5) * col_width); // center of bucket column

            let (avg, env_opt) = if let Some(b) = bucket {
                let avg = b.sum / b.count as f64;
                last_avg = Some(avg);
                let y_min = round_to_pixel(self.value_to_y(b.min, min_val, max_val, pos_min, pos_max));
                let y_max = round_to_pixel(self.value_to_y(b.max, min_val, max_val, pos_min, pos_max));
                let env_opt = if b.count > 1 && (y_min - y_max).abs() > 0.5 {
                    Some((y_min, y_max))
                } else {
                    None
                };
                (avg, env_opt)
            } else {
                // Empty bucket: extend last known value for continuous trend line
                let avg = last_avg.unwrap_or(0.0);
                (avg, None)
            };

            let y_avg = round_to_pixel(self.value_to_y(avg, min_val, max_val, pos_min, pos_max));
            trend.push([x, y_avg]);

            // LOD: skip envelope when zoomed out — it becomes a solid block, trend line is enough
            if points_per_pixel <= Self::ENVELOPE_SKIP_POINTS_PER_PIXEL {
                if let Some((y_min, y_max)) = env_opt {
                    envelope.push((x, y_min, y_max));
                }
            }
        }

        (trend, envelope, min_val, max_val)
    }

    fn value_to_y(&self, value: f64, min: f64, max: f64, pos_min: [f32; 2], pos_max: [f32; 2]) -> f32 {
        let range = max - min;
        if range == 0.0 {
            return (pos_min[1] + pos_max[1]) / 2.0;
        }
        let normalized = (value - min) / range;
        let clamped = normalized.clamp(0.0, 1.0);
        pos_max[1] - (clamped as f32) * (pos_max[1] - pos_min[1])
    }

    fn y_to_value(&self, y: f32, min: f64, max: f64, pos_min: [f32; 2], pos_max: [f32; 2]) -> f64 {
        let range = max - min;
        if range == 0.0 {
            return min;
        }
        let chart_h = pos_max[1] - pos_min[1];
        if chart_h <= 0.0 {
            return min;
        }
        let normalized = (pos_max[1] - y) / chart_h;
        min + (normalized as f64).clamp(0.0, 1.0) * range
    }

    fn time_to_x(&self, time: DateTime<Utc>, time_start: DateTime<Utc>, time_end: DateTime<Utc>, pos_min: [f32; 2], pos_max: [f32; 2]) -> f32 {
        let total_duration = (time_end - time_start).num_milliseconds() as f64;
        if total_duration <= 0.0 {
            return (pos_min[0] + pos_max[0]) / 2.0;
        }
        let elapsed = (time - time_start).num_milliseconds() as f64;
        let normalized = (elapsed / total_duration).clamp(0.0, 1.0);
        pos_min[0] + (normalized as f32) * (pos_max[0] - pos_min[0])
    }

    fn draw_dashed_vertical_line(
        draw_list: &imgui::DrawListMut,
        x: f32,
        y_min: f32,
        y_max: f32,
        color: [f32; 4],
        thickness: f32,
    ) {
        const DASH: f32 = 5.0;
        const GAP: f32 = 4.0;
        let mut y = y_min;
        while y < y_max {
            let y1 = (y + DASH).min(y_max);
            draw_list
                .add_line([x, y], [x, y1], color)
                .thickness(thickness)
                .build();
            y = y1 + GAP;
        }
    }
}

#[cfg(test)]
mod time_axis_tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn raw_window_matches_axis_mapping_for_secondary() {
        let t0 = Utc.with_ymd_and_hms(2020, 1, 1, 0, 0, 0).unwrap();
        let time_start = t0 + Duration::seconds(100);
        let time_end = t0 + Duration::seconds(200);
        let align = Duration::seconds(15);
        let (raw_start, raw_end) = raw_time_window_matching_primary_visible_range(time_start, time_end, align);

        let mid_raw = raw_start + Duration::seconds(40);
        let mid_axis = raw_to_primary_axis_time(mid_raw, align);
        assert!(
            mid_axis >= time_start && mid_axis <= time_end,
            "mapped time should stay inside primary window"
        );

        assert_eq!(raw_to_primary_axis_time(raw_start, align), time_start);
        assert_eq!(raw_to_primary_axis_time(raw_end, align), time_end);
    }

    #[test]
    fn primary_series_align_zero_is_identity() {
        let t = Utc.with_ymd_and_hms(2021, 6, 15, 12, 0, 0).unwrap();
        assert_eq!(raw_to_primary_axis_time(t, Duration::zero()), t);
        let (a, b) = raw_time_window_matching_primary_visible_range(t, t + Duration::seconds(5), Duration::zero());
        assert_eq!(a, t);
        assert_eq!(b, t + Duration::seconds(5));
    }
}

/// Signal browser for DBC signal selection
pub struct SignalBrowser {
    pub visible_signals: Vec<String>,
    pub selected_signal: Option<String>,
}

impl SignalBrowser {
    pub fn new() -> Self {
        Self {
            visible_signals: Vec::new(),
            selected_signal: None,
        }
    }

    pub fn add_signal(&mut self, name: &str) {
        if !self.visible_signals.contains(&name.to_string()) {
            self.visible_signals.push(name.to_string());
        }
    }

    pub fn remove_signal(&mut self, name: &str) {
        self.visible_signals.retain(|s| s != name);
    }

    pub fn toggle_signal(&mut self, name: &str) {
        if self.visible_signals.contains(&name.to_string()) {
            self.remove_signal(name);
        } else {
            self.add_signal(name);
        }
    }

    pub fn is_visible(&self, name: &str) -> bool {
        self.visible_signals.contains(&name.to_string())
    }

    pub fn render(&mut self, ui: &Ui, available_signals: &[&str]) {
        ui.text("Available Signals:");
        ui.separator();

        for signal in available_signals {
            let is_visible = self.is_visible(signal);
            let mut visible = is_visible;

            if ui.checkbox(signal, &mut visible) {
                if visible != is_visible {
                    self.toggle_signal(signal);
                }
            }

            if ui.is_item_hovered() {
                ui.tooltip(|| {
                    ui.text(format!("Signal: {}", signal));
                    ui.text("Click to toggle visibility");
                });
            }
        }
    }
}
