//! Embedded MCP (Streamable HTTP) panel under **Plugins → MCP server…**.

use crate::mcp::McpAppContextHandle;
use imgui::Ui;
use tokio_util::sync::CancellationToken;

pub struct EmbeddedMcpPanel {
    pub show_window: bool,
    pub port: u32,
    /// `true` = HTTP JSON (`application/json`); `false` = SSE (`text/event-stream`).
    pub http_json_transport: bool,
    pub running: bool,
    cancel: Option<CancellationToken>,
    pub bind_display: String,
    pub last_error: Option<String>,
}

impl EmbeddedMcpPanel {
    pub fn new(port: u16, http_json: bool) -> Self {
        Self {
            show_window: false,
            port: u32::from(port),
            http_json_transport: http_json,
            running: false,
            cancel: None,
            bind_display: String::new(),
            last_error: None,
        }
    }

    pub fn stop(&mut self) {
        if let Some(c) = self.cancel.take() {
            c.cancel();
        }
        self.running = false;
        self.bind_display.clear();
    }

    /// Renders the window. Call [`crate::mcp`] snapshot update from the app (e.g. `AppState::sync_mcp_app_context`) while this window is open or before starting the server.
    /// Returns `true` when persisted defaults (port / mode) should be saved.
    pub fn render(
        &mut self,
        ui: &Ui,
        rt: &tokio::runtime::Runtime,
        app_context: &McpAppContextHandle,
    ) -> bool {
        let mut save_settings = false;
        if !self.show_window {
            return false;
        }

        let mut open = self.show_window;
        ui.window("MCP server")
            .opened(&mut open)
            .build(|| {
                ui.text_wrapped(
                    "Local Streamable HTTP MCP endpoint (127.0.0.1 only). \
                     Point MCP clients at the URL below. Stop the server when done.",
                );
                ui.separator();

                let mut port_i = self.port as i32;
                ui.set_next_item_width(120.0);
                if ui
                    .input_int("Port", &mut port_i)
                    .chars_decimal(true)
                    .build()
                {
                    self.port = port_i.clamp(1, 65535) as u32;
                    save_settings = true;
                }

                ui.text("Response mode:");
                if ui.radio_button_bool("SSE (text/event-stream)", !self.http_json_transport) {
                    self.http_json_transport = false;
                    save_settings = true;
                }
                ui.same_line();
                if ui.radio_button_bool("HTTP JSON (application/json)", self.http_json_transport) {
                    self.http_json_transport = true;
                    save_settings = true;
                }

                if self.running {
                    ui.text_colored([0.2, 1.0, 0.35, 1.0], "Status: running");
                    ui.text(&self.bind_display);
                    if ui.button("Stop server") {
                        if let Some(c) = self.cancel.take() {
                            c.cancel();
                        }
                        self.running = false;
                        self.bind_display.clear();
                    }
                } else {
                    if ui.button("Start server") {
                        self.last_error = None;
                        match crate::mcp::spawn_http_server(
                            rt.handle(),
                            self.port as u16,
                            self.http_json_transport,
                            app_context.clone(),
                        ) {
                            Ok(token) => {
                                self.cancel = Some(token);
                                self.running = true;
                                self.bind_display = format!(
                                    "http://127.0.0.1:{}/mcp",
                                    self.port
                                );
                                save_settings = true;
                            }
                            Err(e) => {
                                self.last_error = Some(format!("{e}"));
                            }
                        }
                    }
                    if let Some(ref e) = self.last_error {
                        ui.text_colored([1.0, 0.35, 0.35, 1.0], e);
                    }
                }
            });

        self.show_window = open;
        if !self.show_window && self.running {
            self.stop();
        }

        save_settings
    }
}
