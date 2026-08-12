use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FrChannel {
    A = 0,
    B = 1,
}

impl FrChannel {
    pub fn from_bus(bus: u8) -> Self {
        if bus == 1 {
            FrChannel::B
        } else {
            FrChannel::A
        }
    }

    /// Map UART / firmware channel byte (0 = A, 1 = B).
    pub fn from_wire(channel: u8) -> Self {
        if channel == 1 {
            FrChannel::B
        } else {
            FrChannel::A
        }
    }

    pub fn as_bus(self) -> u8 {
        self as u8
    }
}

#[derive(Clone, Copy)]
pub struct FrPayload {
    bytes: [u8; 254],
    len: u16,
}

impl FrPayload {
    pub fn new() -> Self {
        Self {
            bytes: [0; 254],
            len: 0,
        }
    }

    pub fn from_slice(data: &[u8]) -> Self {
        let mut bytes = [0u8; 254];
        let len = data.len().min(254);
        bytes[..len].copy_from_slice(&data[..len]);
        Self {
            bytes,
            len: len as u16,
        }
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.len as usize]
    }

    pub fn to_vec(&self) -> Vec<u8> {
        self.as_slice().to_vec()
    }

    pub fn len(&self) -> usize {
        self.len as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Default for FrPayload {
    fn default() -> Self {
        Self::new()
    }
}

impl std::ops::Deref for FrPayload {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        self.as_slice()
    }
}

impl std::fmt::Debug for FrPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.as_slice())
    }
}

impl PartialEq for FrPayload {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl Serialize for FrPayload {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.as_slice().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for FrPayload {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let bytes = Vec::<u8>::deserialize(deserializer)?;
        Ok(FrPayload::from_slice(&bytes))
    }
}

impl From<Vec<u8>> for FrPayload {
    fn from(v: Vec<u8>) -> Self {
        Self::from_slice(&v)
    }
}

impl From<&[u8]> for FrPayload {
    fn from(s: &[u8]) -> Self {
        Self::from_slice(s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FrMessageKind {
    FlexRayFrame,
    FlexteraTelemetry,
    HostCommand,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrMessage {
    pub timestamp: DateTime<Utc>,
    pub bus: u8,
    pub channel: FrChannel,
    pub slot_id: u16,
    /// Chart / list key (bus + channel + slot).
    pub id: u32,
    pub cycle: u8,
    pub macrotick: u16,
    /// Payload length reported by the FlexRay header, in 16-bit words.
    #[serde(default)]
    pub payload_length_words: u8,
    /// FlexRay header CRC reported by the controller.
    #[serde(default)]
    pub header_crc: u16,
    /// Raw controller header flags (including preamble/non-null state).
    #[serde(default)]
    pub header_flags: u16,
    /// Raw slot status reported by the controller.
    #[serde(default)]
    pub slot_status: u16,
    /// Header flags recovered by matching the controller's CRC-11.
    #[serde(default)]
    pub sync: bool,
    #[serde(default)]
    pub startup: bool,
    /// Calculated channel-dependent 24-bit frame CRC when HCRC was valid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_crc: Option<u32>,
    pub data: FrPayload,
    pub kind: FrMessageKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flextera_samples: Option<[u16; 4]>,
}

impl FrMessage {
    pub fn new(bus: u8, channel: FrChannel, slot_id: u16, data: FrPayload) -> Self {
        let id = frame_key(bus, channel, slot_id);
        Self {
            timestamp: Utc::now(),
            bus,
            channel,
            slot_id,
            id,
            cycle: 0,
            macrotick: 0,
            payload_length_words: (data.len() / 2).min(u8::MAX as usize) as u8,
            header_crc: 0,
            header_flags: 0,
            slot_status: 0,
            sync: false,
            startup: false,
            frame_crc: None,
            data,
            kind: FrMessageKind::FlexRayFrame,
            flextera_samples: None,
        }
    }

    pub fn from_log_row(timestamp: DateTime<Utc>, bus: u8, id: u32, data: FrPayload) -> Self {
        Self::from_csv_row(timestamp, bus, id, None, None, data)
    }

    /// Build a message from a CSV row (`id` may be a slot, legacy ID, or full `frame_key`).
    pub fn from_csv_row(
        timestamp: DateTime<Utc>,
        bus_col: u8,
        id: u32,
        slot_col: Option<u16>,
        channel_col: Option<u8>,
        data: FrPayload,
    ) -> Self {
        use crate::core::cluster::{frame_key, frame_key_bus, frame_key_channel, frame_key_slot};

        let (bus, channel, slot_id, frame_id) = if id > 0xFFFF {
            (
                frame_key_bus(id),
                FrChannel::from_wire(frame_key_channel(id)),
                frame_key_slot(id),
                id,
            )
        } else if let Some(slot) = slot_col {
            let channel = channel_col
                .map(FrChannel::from_wire)
                .unwrap_or_else(|| FrChannel::from_bus(bus_col));
            (
                bus_col,
                channel,
                slot,
                frame_key(bus_col, channel.as_bus(), slot),
            )
        } else {
            let slot_id = id as u16;
            let channel = channel_col
                .map(FrChannel::from_wire)
                .unwrap_or_else(|| FrChannel::from_bus(bus_col));
            (
                bus_col,
                channel,
                slot_id,
                frame_key(bus_col, channel.as_bus(), slot_id),
            )
        };

        Self {
            timestamp,
            bus,
            channel,
            slot_id,
            id: frame_id,
            cycle: 0,
            macrotick: 0,
            payload_length_words: (data.len() / 2).min(u8::MAX as usize) as u8,
            header_crc: 0,
            header_flags: 0,
            slot_status: 0,
            sync: false,
            startup: false,
            frame_crc: None,
            data,
            kind: FrMessageKind::FlexRayFrame,
            flextera_samples: None,
        }
    }

    pub fn frame_key(&self) -> u32 {
        self.id
    }

    pub fn hex_data(&self) -> String {
        self.data
            .iter()
            .map(|b| format!("{:02X}", b))
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn timestamp_unix(&self) -> f64 {
        self.timestamp.timestamp_millis() as f64 / 1000.0
    }

    pub fn parse_hex(hex: &str) -> anyhow::Result<FrPayload> {
        let hex = hex.replace(' ', "");
        let hex = hex
            .strip_prefix("0x")
            .or_else(|| hex.strip_prefix("0X"))
            .unwrap_or(&hex);
        if hex.len() % 2 != 0 {
            anyhow::bail!("Hex string must have even length");
        }
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| anyhow::anyhow!("Failed to parse hex: {}", e))?;
        Ok(FrPayload::from_slice(&bytes))
    }

    /// Build a FlexRay RX frame from board UART snapshot words (`FlexRay_RXBuffer` on the MCU).
    pub fn from_flexray_rx(
        bus: u8,
        channel: FrChannel,
        slot_id: u16,
        cycle: u8,
        payload_words: &[u16],
    ) -> Self {
        Self::from_flexray_capture(
            bus,
            channel,
            slot_id,
            cycle,
            payload_words.len().min(u8::MAX as usize) as u8,
            payload_words,
            0,
            0,
            0,
        )
    }

    /// Build a live frame from one validated FlexTeraRay message-buffer record.
    #[allow(clippy::too_many_arguments)]
    pub fn from_flexray_capture(
        bus: u8,
        channel: FrChannel,
        slot_id: u16,
        cycle: u8,
        payload_length_words: u8,
        payload_words: &[u16],
        header_crc: u16,
        header_flags: u16,
        slot_status: u16,
    ) -> Self {
        let mut payload = FrPayload::new();
        let word_count = payload_words.len().min(16);
        for (i, &w) in payload_words.iter().enumerate().take(word_count) {
            let off = i * 2;
            payload.bytes[off] = (w & 0xFF) as u8;
            payload.bytes[off + 1] = (w >> 8) as u8;
        }
        payload.len = (word_count * 2).min(254) as u16;
        let inferred_flags =
            crate::core::infer_flexray_header_flags(slot_id, payload_length_words, header_crc);
        let (sync, startup) = inferred_flags.unwrap_or((false, false));
        let payload_preamble = (header_flags & 0x4000) != 0;
        let non_null = (header_flags & 0x2000) != 0;
        let frame_crc = inferred_flags
            .filter(|_| word_count == usize::from(payload_length_words))
            .map(|_| {
                crate::core::flexray_frame_crc24(
                    channel.as_bus(),
                    payload_preamble,
                    non_null,
                    sync,
                    startup,
                    slot_id,
                    payload_length_words,
                    header_crc,
                    cycle,
                    payload.as_slice(),
                )
            });
        let id = frame_key(bus, channel, slot_id);
        Self {
            timestamp: Utc::now(),
            bus,
            channel,
            slot_id,
            id,
            cycle,
            macrotick: 0,
            payload_length_words,
            header_crc,
            header_flags,
            slot_status,
            sync,
            startup,
            frame_crc,
            data: payload,
            kind: FrMessageKind::FlexRayFrame,
            flextera_samples: None,
        }
    }

    /// Back-compat: maps old call sites to [`from_flexray_rx`] on slot 4 channel A.
    pub fn from_flextera_telemetry(bus: u8, samples: [u16; 4]) -> Self {
        let mut words = [0u16; 8];
        words[..4].copy_from_slice(&samples);
        Self::from_flexray_rx(bus, FrChannel::A, 4, 0, &words)
    }
}

pub fn frame_key(bus: u8, channel: FrChannel, slot_id: u16) -> u32 {
    crate::core::cluster::frame_key(bus, channel.as_bus(), slot_id)
}
