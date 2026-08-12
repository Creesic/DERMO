//! FlexRay build: CAN-specific plugins removed.

use imgui::Ui;
use std::collections::HashMap;
use crate::core::FrMessage;
use crate::hardware::flexray_manager::ManagerMessage;

pub struct PluginContext<'a> {
    pub queue_send: &'a mut Vec<(u8, FrMessage)>,
    pub is_connected: bool,
    pub has_playback: bool,
    pub connected_buses: &'a [u8],
    pub connected_interfaces: &'a [(u8, String)],
}

pub trait Plugin: Send {
    fn id(&self) -> &str;
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn render(
        &mut self,
        ui: &Ui,
        ctx: &mut PluginContext,
        messages: &[ManagerMessage],
        is_open: &mut bool,
    );
}

pub struct PluginRegistry {
    plugins: HashMap<String, Box<dyn Plugin>>,
    visibility: HashMap<String, bool>,
}

impl PluginRegistry {
    pub fn new() -> Self {
        Self {
            plugins: HashMap::new(),
            visibility: HashMap::new(),
        }
    }

    pub fn register(&mut self, plugin: Box<dyn Plugin>) {
        let id = plugin.id().to_string();
        self.visibility.insert(id.clone(), false);
        self.plugins.insert(id, plugin);
    }

    pub fn plugins(&self) -> impl Iterator<Item = (&str, &str, &str)> {
        self.plugins
            .iter()
            .map(|(id, p)| (id.as_str(), p.name(), p.description()))
    }

    pub fn render_plugin(
        &mut self,
        id: &str,
        ui: &Ui,
        ctx: &mut PluginContext,
        messages: &[ManagerMessage],
    ) -> bool {
        if let Some(plugin) = self.plugins.get_mut(id) {
            let mut is_open = true;
            plugin.render(ui, ctx, messages, &mut is_open);
            if !is_open {
                self.set_visible(id, false);
            }
            true
        } else {
            false
        }
    }

    pub fn is_visible(&self, id: &str) -> bool {
        self.visibility.get(id).copied().unwrap_or(false)
    }

    pub fn set_visible(&mut self, id: &str, visible: bool) {
        self.visibility.insert(id.to_string(), visible);
    }

    pub fn toggle_visible(&mut self, id: &str) {
        let v = self.visibility.entry(id.to_string()).or_insert(false);
        *v = !*v;
    }
}

impl Default for PluginRegistry {
    fn default() -> Self {
        Self::new()
    }
}
