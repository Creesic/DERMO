use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use anyhow::{Context, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ByteOrder {
    Intel,
    Motorola,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ValueType {
    Unsigned,
    Signed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClusterSignal {
    pub name: String,
    pub start_bit: u16,
    pub bit_length: u16,
    pub factor: f64,
    pub offset: f64,
    pub unit: Option<String>,
    #[serde(default)]
    pub byte_order: ByteOrder,
    #[serde(default)]
    pub value_type: ValueType,
    #[serde(default)]
    pub signed: bool,
    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
    #[serde(default)]
    pub multiplexor: bool,
}

impl Default for ByteOrder {
    fn default() -> Self {
        ByteOrder::Intel
    }
}

impl Default for ValueType {
    fn default() -> Self {
        ValueType::Unsigned
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClusterFrame {
    pub slot_id: u16,
    pub name: String,
    pub channel: u8,
    pub id: u32,
    pub dlc: u8,
    pub payload_length: u16,
    /// Pre-computed FlexRay header CRC-11 when this slot is a key/sync frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_crc: Option<u16>,
    #[serde(default)]
    pub sync_frame: bool,
    #[serde(default)]
    pub startup_frame: bool,
    pub signals: Vec<ClusterSignal>,
}

impl ClusterFrame {
    pub fn new(id: u32, name: impl Into<String>, dlc: u8) -> Self {
        Self {
            slot_id: (id & 0xFFFF) as u16,
            name: name.into(),
            channel: 0,
            id,
            dlc,
            payload_length: dlc as u16,
            header_crc: None,
            sync_frame: false,
            startup_frame: false,
            signals: Vec::new(),
        }
    }

    /// Payload length in bytes (DBC `size` compatibility).
    pub fn size(&self) -> u8 {
        self.dlc
    }

    pub fn add_signal(&mut self, signal: ClusterSignal) {
        self.signals.push(signal);
    }
}

/// Cluster description (replaces DBC).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClusterFile {
    pub name: String,
    pub version: String,
    #[serde(alias = "frames")]
    pub messages: Vec<ClusterFrame>,
    pub value_tables: HashMap<String, Vec<ValueDescription>>,
    #[serde(skip)]
    pub frame_lookup: HashMap<u32, ClusterFrame>,
    #[serde(skip)]
    pub message_lookup: HashMap<u32, ClusterFrame>,
    #[serde(skip)]
    pub file_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValueDescription {
    pub value: i64,
    pub description: String,
}

impl ClusterFile {
    pub fn new() -> Self {
        Self::flextera_demo_two_node()
    }

    pub fn flextera_demo_two_node() -> Self {
        let slot4_signals: Vec<ClusterSignal> = (0..8u16)
            .map(|i| signal_u16(&format!("Slot4_Word{}", i), i * 16))
            .collect();
        let slot1_signals: Vec<ClusterSignal> = (0..8u16)
            .map(|i| signal_u16(&format!("Slot1_Word{}", i), i * 16))
            .collect();
        let params = crate::core::flextera_cluster::FlexTeraClusterParams::DEMO;
        let messages = vec![
            ClusterFrame {
                slot_id: 1,
                name: "FR_Slot1".into(),
                channel: 0,
                id: frame_key(0, 0, 1),
                dlc: 16,
                payload_length: 16,
                header_crc: Some(params.p_key_slot_header_crc_node1),
                sync_frame: true,
                startup_frame: true,
                signals: slot1_signals,
            },
            ClusterFrame {
                slot_id: 4,
                name: "FR_Slot4".into(),
                channel: 0,
                id: frame_key(0, 0, 4),
                dlc: 16,
                payload_length: 16,
                header_crc: Some(params.p_key_slot_header_crc_node2),
                sync_frame: true,
                startup_frame: true,
                signals: slot4_signals,
            },
        ];
        let mut cluster = Self {
            name: "FlexTera_TwoNode_Demo".into(),
            version: "1.0".into(),
            messages,
            value_tables: HashMap::new(),
            frame_lookup: HashMap::new(),
            message_lookup: HashMap::new(),
            file_path: None,
        };
        cluster.rebuild_lookup();
        cluster
    }

    fn rebuild_lookup(&mut self) {
        self.frame_lookup.clear();
        self.message_lookup.clear();
        for f in &self.messages {
            let key = frame_key(0, f.channel, f.slot_id);
            self.frame_lookup.insert(key, f.clone());
            self.message_lookup.insert(key, f.clone());
        }
    }

    pub fn get_frame(&self, channel: u8, slot_id: u16) -> Option<&ClusterFrame> {
        self.frame_lookup.get(&frame_key(0, channel, slot_id))
    }

    /// Resolve a cluster frame by message id (full `frame_key` including bus, or legacy id).
    pub fn get_message(&self, id: u32) -> Option<&ClusterFrame> {
        if let Some(f) = self.message_lookup.get(&id) {
            return Some(f);
        }
        self.get_frame(frame_key_channel(id), frame_key_slot(id))
    }

    pub fn get_message_mut(&mut self, id: u32) -> Option<&mut ClusterFrame> {
        let channel = frame_key_channel(id);
        let slot_id = frame_key_slot(id);
        self.messages
            .iter_mut()
            .find(|f| f.channel == channel && f.slot_id == slot_id)
    }

    pub fn add_message(&mut self, frame: ClusterFrame) {
        self.messages.push(frame);
        self.rebuild_lookup();
    }

    pub fn load<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref();
        if path.extension().and_then(|e| e.to_str()) == Some("json") {
            return Self::load_json(path);
        }
        anyhow::bail!("FlexRay cluster files: use .json (export from cluster editor) or built-in demo");
    }

    pub fn load_json<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref();
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read cluster file: {:?}", path))?;
        let mut cluster: ClusterFile = serde_json::from_str(&content)?;
        cluster.file_path = Some(path.to_string_lossy().to_string());
        cluster.rebuild_lookup();
        Ok(cluster)
    }

    pub fn save_json<P: AsRef<Path>>(&self, path: P) -> Result<()> {
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(path, json)?;
        Ok(())
    }

    /// Save cluster (JSON for `.json`, otherwise same as `save_json`).
    pub fn save<P: AsRef<Path>>(&self, path: P) -> Result<()> {
        self.save_json(path)
    }
}

impl Default for ClusterFile {
    fn default() -> Self {
        Self::flextera_demo_two_node()
    }
}

/// Canonical FlexRay frame identity: bus (hardware) + channel + static slot.
pub fn frame_key(bus: u8, channel: u8, slot_id: u16) -> u32 {
    (bus as u32) << 24 | (channel as u32) << 16 | slot_id as u32
}

pub fn frame_key_bus(id: u32) -> u8 {
    (id >> 24) as u8
}

pub fn frame_key_channel(id: u32) -> u8 {
    ((id >> 16) & 0xFF) as u8
}

pub fn frame_key_slot(id: u32) -> u16 {
    (id & 0xFFFF) as u16
}

/// Cluster definitions are bus-agnostic; same as `frame_key(0, channel, slot_id)`.
pub fn frame_lookup_key(channel: u8, slot_id: u16) -> u32 {
    frame_key(0, channel, slot_id)
}

#[cfg(test)]
mod frame_key_tests {
    use super::*;

    #[test]
    fn bus_zero_matches_legacy_lookup_key() {
        assert_eq!(frame_key(0, 0, 4), frame_lookup_key(0, 4));
    }

    #[test]
    fn get_message_resolves_bus_one_id() {
        let cluster = ClusterFile::flextera_demo_two_node();
        let id = frame_key(1, 0, 4);
        assert!(cluster.get_message(id).is_some());
    }
}

fn signal_u16(name: &str, start_bit: u16) -> ClusterSignal {
    ClusterSignal {
        name: name.into(),
        start_bit,
        bit_length: 16,
        factor: 1.0,
        offset: 0.0,
        unit: None,
        byte_order: ByteOrder::Intel,
        value_type: ValueType::Unsigned,
        signed: false,
        minimum: None,
        maximum: None,
        multiplexor: false,
    }
}
