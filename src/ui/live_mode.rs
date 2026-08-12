use imgui::{Condition, StyleColor, Ui};
use crate::hardware::flexray_interface::{FlexRayConfig, InterfaceType};
use crate::hardware::flexray_manager::ConnectionStatus;
use chrono::{Utc, Timelike};

/// Live mode state for hardware interface management
pub struct LiveModeState {
    /// Whether live mode is active (connected to hardware)
    pub is_active: bool,
    /// Whether currently recording/capturing data
    pub is_recording: bool,
    /// Selected interface name
    pub selected_interface: Option<String>,
    /// Available interfaces
    pub available_interfaces: Vec<InterfaceInfoUI>,
    /// Connection configuration
    pub config: LiveFlexRayConfig,
    /// Connection status message
    pub status_message: String,
    /// Statistics
    pub stats: LiveStats,
    /// Messages received in live mode
    pub live_messages: Vec<LiveMessage>,
    /// Maximum messages to keep
    pub max_live_messages: usize,
    /// Recording start time
    pub recording_start: Option<chrono::DateTime<Utc>>,
    /// Request to save data
    pub save_requested: bool,
    /// Connected interfaces (for multi-bus support)
    pub connected_interfaces: Vec<ConnectedInterface>,
}

/// State for a connected interface
#[derive(Clone)]
pub struct ConnectedInterface {
    /// Bus ID for this interface
    pub bus_id: u8,
    /// Interface name (e.g., "/dev/ttyUSB0")
    pub interface_name: String,
    /// Current connection status
    pub status: ConnectionStatus,
    /// Number of messages received
    pub messages_received: u64,
    /// Number of errors
    pub errors: u64,
}

/// Interface info for UI
#[derive(Clone)]
pub struct InterfaceInfoUI {
    pub name: String,
    pub interface_type: InterfaceType,
    pub description: String,
    pub available: bool,
}

/// FlexTera USB-UART configuration
#[derive(Clone, Debug)]
pub struct LiveFlexRayConfig {
    pub baud_rate: u32,
    pub auto_start: bool,
}

impl Default for LiveFlexRayConfig {
    fn default() -> Self {
        let cfg = FlexRayConfig::default();
        Self {
            baud_rate: cfg.baud_rate,
            auto_start: true,
        }
    }
}

impl LiveFlexRayConfig {
    pub fn to_flexray_config(&self) -> FlexRayConfig {
        FlexRayConfig {
            baud_rate: self.baud_rate,
        }
    }
}

/// Live statistics
#[derive(Clone, Default)]
pub struct LiveStats {
    pub messages_received: u64,
    pub messages_sent: u64,
    pub errors: u64,
    pub bytes_received: u64,
    pub start_time: Option<chrono::DateTime<Utc>>,
}

/// A single live message
#[derive(Clone)]
pub struct LiveMessage {
    pub timestamp: chrono::DateTime<Utc>,
    pub id: u32,
    pub data: Vec<u8>,
    pub bus: u8,
}

impl LiveModeState {
    pub fn new() -> Self {
        Self {
            is_active: false,
            is_recording: false,
            selected_interface: None,
            available_interfaces: Vec::new(),
            config: LiveFlexRayConfig::default(),
            status_message: String::new(),
            stats: LiveStats::default(),
            live_messages: Vec::new(),
            max_live_messages: usize::MAX,  // No limit - don't truncate recordings
            recording_start: None,
            save_requested: false,
            connected_interfaces: Vec::new(),
        }
    }

    /// Refresh the list of available interfaces
    pub fn refresh_interfaces(&mut self) {
        // Get serial ports
        let serial_ports = crate::hardware::serial_flextera::SerialFlexteraInterface::list_serial_ports();

        self.available_interfaces = serial_ports
            .into_iter()
            .map(|name| InterfaceInfoUI {
                name: name.clone(),
                interface_type: InterfaceType::Serial,
                description: format!("FlexTeraRay passive capture: {}", name),
                available: true,
            })
            .collect();

        // Add mock interface for testing
        self.available_interfaces.push(InterfaceInfoUI {
            name: "mock://virtual".to_string(),
            interface_type: InterfaceType::Virtual,
            description: "Virtual/Mock Interface (for testing)".to_string(),
            available: true,
        });

        // Sort by type then name
        self.available_interfaces.sort_by(|a, b| {
            match (a.interface_type, b.interface_type) {
                (InterfaceType::Serial, InterfaceType::Virtual) => std::cmp::Ordering::Less,
                (InterfaceType::Virtual, InterfaceType::Serial) => std::cmp::Ordering::Greater,
                _ => a.name.cmp(&b.name),
            }
        });
    }

    /// Add a live message
    pub fn add_message(&mut self, id: u32, data: Vec<u8>, bus: u8) {
        let msg = LiveMessage {
            timestamp: Utc::now(),
            id,
            data,
            bus,
        };

        self.live_messages.push(msg);
        self.stats.messages_received += 1;

        // Trim old messages
        while self.live_messages.len() > self.max_live_messages {
            self.live_messages.remove(0);
        }
    }

    /// Clear all live messages
    pub fn clear_messages(&mut self) {
        self.live_messages.clear();
    }

    /// Reset statistics
    pub fn reset_stats(&mut self) {
        self.stats = LiveStats::default();
        if self.is_active {
            self.stats.start_time = Some(Utc::now());
        }
    }

    /// Get messages per second rate
    pub fn get_rate(&self) -> f64 {
        if let Some(start) = self.stats.start_time {
            let elapsed = (Utc::now() - start).num_milliseconds() as f64 / 1000.0;
            if elapsed > 0.0 {
                return self.stats.messages_received as f64 / elapsed;
            }
        }
        0.0
    }

    /// Start recording
    pub fn start_recording(&mut self) {
        self.is_recording = true;
        self.recording_start = Some(Utc::now());
        self.live_messages.clear();  // Clear previous recording
        self.stats = LiveStats::default();
        self.stats.start_time = Some(Utc::now());
    }

    /// Stop recording
    pub fn stop_recording(&mut self) {
        self.is_recording = false;
        // Don't clear recording_start - it's needed for CSV export timestamps
    }

    /// Get recording duration in seconds
    pub fn recording_duration_secs(&self) -> f64 {
        if let Some(start) = self.recording_start {
            (Utc::now() - start).num_milliseconds() as f64 / 1000.0
        } else {
            0.0
        }
    }

    /// Get recording duration as formatted string
    pub fn recording_duration_formatted(&self) -> String {
        let duration_secs = self.recording_duration_secs();
        let hours = (duration_secs / 3600.0) as u32;
        let minutes = ((duration_secs % 3600.0) / 60.0) as u32;
        let seconds = (duration_secs % 60.0) as u32;
        format!("{:02}:{:02}:{:02}", hours, minutes, seconds)
    }

    /// Add a newly connected interface
    pub fn add_connected_interface(&mut self, bus_id: u8, name: String, status: ConnectionStatus) {
        self.connected_interfaces.push(ConnectedInterface {
            bus_id,
            interface_name: name,
            status,
            messages_received: 0,
            errors: 0,
        });
        self.update_active_status();
    }

    /// Remove a disconnected interface
    pub fn remove_connected_interface(&mut self, bus_id: u8) {
        self.connected_interfaces.retain(|iface| iface.bus_id != bus_id);
        self.update_active_status();
    }

    /// Update interface status
    pub fn update_interface_status(&mut self, bus_id: u8, status: ConnectionStatus) {
        if let Some(iface) = self.connected_interfaces.iter_mut().find(|i| i.bus_id == bus_id) {
            iface.status = status;
        }
        self.update_active_status();
    }

    /// Update interface statistics
    pub fn update_interface_stats(&mut self, bus_id: u8, messages_received: u64, errors: u64) {
        if let Some(iface) = self.connected_interfaces.iter_mut().find(|i| i.bus_id == bus_id) {
            iface.messages_received = messages_received;
            iface.errors = errors;
        }
    }

    /// Clear all connected interfaces
    pub fn clear_connected_interfaces(&mut self) {
        self.connected_interfaces.clear();
        self.update_active_status();
    }

    /// Update interface stats from FlexRayManagerCollection
    pub fn sync_interface_stats(&mut self, stats: &[crate::hardware::flexray_collection::InterfaceStats]) {
        for stat in stats {
            self.update_interface_stats(stat.bus_id, stat.messages_received, stat.errors);
            self.update_interface_status(stat.bus_id, stat.status);
        }
    }

    /// Update is_active based on connected interfaces
    fn update_active_status(&mut self) {
        self.is_active = self.connected_interfaces.iter()
            .any(|iface| matches!(iface.status, ConnectionStatus::Connected));
    }

    /// Check if recording is empty
    pub fn has_recorded_data(&self) -> bool {
        !self.live_messages.is_empty()
    }
}

impl Default for LiveModeState {
    fn default() -> Self {
        Self::new()
    }
}

/// Hardware manager window for live mode
pub struct HardwareManagerWindow {
    state: LiveModeState,
    bitrate_input: String,
    show_config: bool,
}

impl HardwareManagerWindow {
    pub fn new() -> Self {
        let mut state = LiveModeState::new();
        state.refresh_interfaces();

        Self {
            bitrate_input: state.config.baud_rate.to_string(),
            state,
            show_config: true,
        }
    }

    pub fn state(&self) -> &LiveModeState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut LiveModeState {
        &mut self.state
    }

    /// Render the hardware manager window
    pub fn render(&mut self, ui: &Ui, is_open: &mut bool) -> LiveModeAction {
        let mut action = LiveModeAction::None;

        ui.window("Hardware Manager")
            .size([350.0, 400.0], Condition::FirstUseEver)
            .position([420.0, 450.0], Condition::FirstUseEver)
            .opened(is_open)
            .build(|| {
                action = self.render_content(ui);
            });

        action
    }

    /// Render content without window wrapper - for embedding in workspace
    pub fn render_content(&mut self, ui: &Ui) -> LiveModeAction {
        let mut action = LiveModeAction::None;

        // Connection status
        let status_color = if self.state.is_active {
            [0.0, 1.0, 0.0, 1.0]
        } else {
            [1.0, 0.5, 0.0, 1.0]
        };

        ui.text_colored(status_color, if self.state.is_active { "● Connected" } else { "○ Disconnected" });
        ui.same_line();
        if ui.small_button("Refresh") {
            self.state.refresh_interfaces();
        }

        ui.separator();

        // Recording controls
        ui.text("Recording:");
        ui.same_line();

        // Recording status indicator
        let recording_color = if self.state.is_recording {
            [1.0, 0.0, 0.0, 1.0]  // Red for recording
        } else {
            [0.5, 0.5, 0.5, 1.0]  // Gray for stopped
        };
        ui.text_colored(recording_color, if self.state.is_recording {
            format!("● REC {}", self.state.recording_duration_formatted())
        } else {
            format!("○ Stopped ({})", self.state.recording_duration_formatted())
        });
        ui.same_line();

        // Start/Stop recording button
        if self.state.is_recording {
            if ui.small_button("Stop") {
                self.state.stop_recording();
                action = LiveModeAction::StopRecording;
            }
        } else {
            let can_record = self.state.is_active;
            let _disabled = if !can_record {
                Some(ui.begin_disabled(true))
            } else {
                None
            };

            if ui.small_button("Start Recording") {
                self.state.start_recording();
                action = LiveModeAction::StartRecording;
            }

            drop(_disabled);
        }
        ui.same_line();

        // Save button
        let can_save = self.state.has_recorded_data();
        let _disabled = if !can_save {
            Some(ui.begin_disabled(true))
        } else {
            None
        };

        if ui.small_button("Save") {
            self.state.save_requested = true;
            action = LiveModeAction::SaveData;
        }

        drop(_disabled);

        ui.separator();

        // Interface selection
        ui.text("Available Interfaces:");
        if self.state.available_interfaces.is_empty() {
            ui.text_colored([0.7, 0.7, 0.7, 1.0], "No interfaces found");
        } else {
            for iface in &self.state.available_interfaces {
                let is_selected = self.state.selected_interface.as_ref() == Some(&iface.name);
                let _tok = if is_selected {
                    Some(ui.push_style_color(StyleColor::Header, [0.3, 0.3, 0.5, 1.0]))
                } else {
                    None
                };

                let type_icon = match iface.interface_type {
                    InterfaceType::Serial => "[USB]",
                    InterfaceType::Virtual => "[SIM]",
                };

                let label = format!("{} {}", type_icon, iface.name);

                if ui.selectable(&label) {
                    self.state.selected_interface = Some(iface.name.clone());
                }

                drop(_tok);

                // Show description on hover
                if ui.is_item_hovered() {
                    ui.tooltip(|| {
                        ui.text(&iface.description);
                        ui.text(format!("Type: {:?}", iface.interface_type));
                    });
                }
            }
        }

        ui.separator();

        // Configuration
        if ui.collapsing_header("Configuration", imgui::TreeNodeFlags::empty()) {
            ui.text("UART baud:");
            ui.same_line();
            ui.input_text("##baud", &mut self.bitrate_input).build();
            if let Ok(val) = self.bitrate_input.parse::<u32>() {
                self.state.config.baud_rate = val;
            }
            ui.text("Presets:");
            ui.same_line();
            for &preset in &[115_200, 230_400, 460_800, 921_600] {
                if ui.small_button(&format!("{}", preset)) {
                    self.state.config.baud_rate = preset;
                    self.bitrate_input = preset.to_string();
                }
                ui.same_line();
            }
            ui.new_line();
            ui.text_wrapped(
                "Current FlexTeraRay sniffer firmware reports slot, channel, cycle, header metadata, and up to eight payload words. Live hardware access is receive-only; DERMO cannot transmit or pulse PORST.",
            );
            ui.new_line();
            ui.checkbox("Auto-start Capture", &mut self.state.config.auto_start);
        }

        ui.separator();

        // Connected Interfaces section
        if !self.state.connected_interfaces.is_empty() {
            ui.text(format!("Connected Interfaces ({}):", self.state.connected_interfaces.len()));

            for iface in &self.state.connected_interfaces {
                let status_color = match iface.status {
                    ConnectionStatus::Connected => [0.0, 1.0, 0.0, 1.0],
                    ConnectionStatus::Connecting => [1.0, 0.8, 0.0, 1.0],
                    ConnectionStatus::Error => [1.0, 0.0, 0.0, 1.0],
                    ConnectionStatus::Disconnected => [0.5, 0.5, 0.5, 1.0],
                };

                let header = format!("Bus {} - {}", iface.bus_id, iface.interface_name);
                if ui.collapsing_header(&header, imgui::TreeNodeFlags::empty()) {
                    ui.indent();

                    // Status indicator
                    ui.text_colored(status_color, format!("{:?}", iface.status));

                    // Statistics
                    ui.text(format!("Messages: {} | Errors: {}", iface.messages_received, iface.errors));

                    // Disconnect button for this interface
                    if ui.small_button(&format!("Disconnect Bus {}", iface.bus_id)) {
                        action = LiveModeAction::DisconnectBus { bus_id: iface.bus_id };
                    }

                    ui.unindent();
                }
            }

            ui.separator();

            // "Disconnect All" button
            if ui.button("Disconnect All") {
                action = LiveModeAction::DisconnectAll;
            }
        }

        // Connect button (for new interfaces)
        let can_connect = self.state.selected_interface.is_some();
        let _disabled = if !can_connect {
            Some(ui.begin_disabled(true))
        } else {
            None
        };

        if ui.button("Connect") {
            if let Some(ref iface) = self.state.selected_interface {
                self.state.stats.start_time = Some(Utc::now());
                self.state.status_message = format!("Connecting to {}...", iface);
                action = LiveModeAction::Connect {
                    interface: iface.clone(),
                    config: self.state.config.clone(),
                };
            }
        }

        drop(_disabled);

        // Status message
        if !self.state.status_message.is_empty() {
            ui.text_colored([0.7, 0.7, 0.7, 1.0], &self.state.status_message);
        }

        ui.separator();

        // Statistics
        if ui.collapsing_header("Statistics", imgui::TreeNodeFlags::empty()) {
            ui.text(format!("Messages Received: {}", self.state.stats.messages_received));
            ui.text(format!("Messages Sent: {}", self.state.stats.messages_sent));
            ui.text(format!("Errors: {}", self.state.stats.errors));
            ui.text(format!("Rate: {:.1} msg/s", self.state.get_rate()));

            if let Some(start) = self.state.stats.start_time {
                let elapsed = (Utc::now() - start).num_seconds();
                ui.text(format!("Running for: {}s", elapsed));
            }

            if ui.small_button("Reset Stats") {
                self.state.reset_stats();
            }
        }

        action
    }
}

impl Default for HardwareManagerWindow {
    fn default() -> Self {
        Self::new()
    }
}

/// Actions from the hardware manager
#[derive(Clone, Debug)]
pub enum LiveModeAction {
    None,
    Connect {
        interface: String,
        config: LiveFlexRayConfig,
    },
    Disconnect,
    DisconnectBus {
        bus_id: u8,
    },
    DisconnectAll,
    StartRecording,
    StopRecording,
    SaveData,
}

/// Live message list window (separate from manager)
pub struct LiveMessageWindow {
    filter_id: String,
    auto_scroll: bool,
    show_timestamp: bool,
}

impl LiveMessageWindow {
    pub fn new() -> Self {
        Self {
            filter_id: String::new(),
            auto_scroll: true,
            show_timestamp: true,
        }
    }

    pub fn render(&mut self, ui: &Ui, state: &LiveModeState, is_open: &mut bool) {
        ui.window("Live Messages")
            .size([450.0, 350.0], Condition::FirstUseEver)
            .position([780.0, 450.0], Condition::FirstUseEver)
            .opened(is_open)
            .build(|| {
                self.render_content(ui, state);
            });
    }

    /// Render content without window wrapper - for embedding in workspace
    pub fn render_content(&mut self, ui: &Ui, state: &LiveModeState) {
        // Filter controls
        ui.text("Filter ID:");
        ui.same_line();
        ui.input_text("##filter", &mut self.filter_id)
            .hint("e.g., 0x123 or 123")
            .build();

        ui.same_line();
        ui.checkbox("Auto-scroll", &mut self.auto_scroll);
        ui.same_line();
        ui.checkbox("Show Timestamp", &mut self.show_timestamp);

        ui.separator();

        // Message count
        ui.text(format!("{} messages", state.live_messages.len()));

        // Use list clipper for performance
        let msg_count = state.live_messages.len() as i32;
        let mut clipper = imgui::ListClipper::new(msg_count).begin(ui);

        while clipper.step() {
            for i in clipper.display_start()..clipper.display_end() {
                let i = i as usize;
                if i >= state.live_messages.len() {
                    continue;
                }

                let msg = &state.live_messages[i];

                // Apply filter
                if !self.filter_id.is_empty() {
                    let filter_lower = self.filter_id.to_lowercase();
                    let id_str = format!("{:03x}", msg.id);
                    if !id_str.contains(&filter_lower) &&
                       !format!("0x{:03x}", msg.id).contains(&filter_lower) {
                        continue;
                    }
                }

                let data_hex: String = msg.data.iter()
                    .map(|b| format!("{:02X}", b))
                    .collect::<Vec<_>>()
                    .join(" ");

                if self.show_timestamp {
                    ui.text(format!(
                        "{:02}:{:02}:{:02}.{:03} | 0x{:03X} | {}",
                        msg.timestamp.hour(),
                        msg.timestamp.minute(),
                        msg.timestamp.second(),
                        msg.timestamp.nanosecond() / 1_000_000,
                        msg.id,
                        data_hex
                    ));
                } else {
                    ui.text(format!("0x{:03X} | {}", msg.id, data_hex));
                }
            }
        }
    }
}

impl Default for LiveMessageWindow {
    fn default() -> Self {
        Self::new()
    }
}

/// Placeholder for the deliberately disabled live transmitter.
pub struct MessageSenderWindow;

impl MessageSenderWindow {
    pub fn new() -> Self {
        Self
    }

    pub fn render(
        &mut self,
        ui: &Ui,
        _is_connected: bool,
        is_open: &mut bool,
    ) -> Option<(u32, Vec<u8>)> {
        ui.window("Send Message")
            .size([300.0, 180.0], Condition::FirstUseEver)
            .position([780.0, 30.0], Condition::FirstUseEver)
            .opened(is_open)
            .build(|| {
                ui.text_colored([1.0, 0.7, 0.0, 1.0], "Transmission disabled");
                ui.separator();
                ui.text_wrapped(
                    "The current FlexTeraRay integration is passive-only. No live serial write or PORST command is available in DERMOflexray.",
                );
            });
        None
    }
}

impl Default for MessageSenderWindow {
    fn default() -> Self {
        Self::new()
    }
}
