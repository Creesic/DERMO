use crate::core::cluster::{ClusterFile, ClusterSignal};
use crate::core::FrMessage;
use chrono::{DateTime, Utc};

#[derive(Debug, Clone)]
pub struct DecodedSignal {
    pub name: String,
    pub physical_value: f64,
    pub raw_value: u64,
    pub raw_integer: i64,
    pub unit: Option<String>,
    pub timestamp: DateTime<Utc>,
    pub frame_key: u32,
    pub slot_id: u16,
    pub cycle: u8,
}

pub struct SignalDecoder {
    cluster: Option<ClusterFile>,
}

impl SignalDecoder {
    pub fn new() -> Self {
        Self { cluster: None }
    }

    pub fn set_cluster(&mut self, cluster: ClusterFile) {
        self.cluster = Some(cluster);
    }

    pub fn clear_cluster(&mut self) {
        self.cluster = None;
    }

    /// Back-compat alias.
    pub fn set_dbc(&mut self, cluster: ClusterFile) {
        self.set_cluster(cluster);
    }

    pub fn clear_dbc(&mut self) {
        self.clear_cluster();
    }

    pub fn decode_message(&self, msg: &FrMessage) -> Vec<DecodedSignal> {
        let cluster = match &self.cluster {
            Some(c) => c,
            None => return Vec::new(),
        };

        let frame = match cluster.get_frame(msg.channel.as_bus(), msg.slot_id) {
            Some(f) => f,
            None => return Vec::new(),
        };

        frame
            .signals
            .iter()
            .filter_map(|sig| self.decode_signal(msg, sig))
            .collect()
    }

    pub fn decode_signal(&self, msg: &FrMessage, signal: &ClusterSignal) -> Option<DecodedSignal> {
        let raw_value = extract_bits(
            msg.data.as_slice(),
            signal.start_bit,
            signal.bit_length,
        )?;
        let raw_integer = if signal.signed {
            sign_extend(raw_value, signal.bit_length) as i64
        } else {
            raw_value as i64
        };
        let physical_value = (raw_integer as f64) * signal.factor + signal.offset;
        Some(DecodedSignal {
            name: signal.name.clone(),
            physical_value,
            raw_value,
            raw_integer,
            unit: signal.unit.clone(),
            timestamp: msg.timestamp,
            frame_key: msg.frame_key(),
            slot_id: msg.slot_id,
            cycle: msg.cycle,
        })
    }
}

pub fn extract_bits(data: &[u8], start_bit: u16, bit_length: u16) -> Option<u64> {
    if bit_length == 0 || bit_length > 64 {
        return None;
    }
    let mut value: u64 = 0;
    for i in 0..bit_length {
        let bit_pos = start_bit + i;
        let byte_idx = (bit_pos / 8) as usize;
        let bit_in_byte = bit_pos % 8;
        if byte_idx >= data.len() {
            return None;
        }
        let bit = (data[byte_idx] >> bit_in_byte) & 1;
        value |= (bit as u64) << i;
    }
    Some(value)
}

fn sign_extend(value: u64, bit_length: u16) -> i64 {
    let shift = 64 - bit_length;
    ((value << shift) as i64) >> shift
}

impl Default for SignalDecoder {
    fn default() -> Self {
        Self::new()
    }
}
