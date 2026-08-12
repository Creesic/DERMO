//! Receive-only FlexTeraRay application UART protocol.
//!
//! The current SPC560P50 capture application emits fixed 36-byte records at
//! 921_600 baud. UART is only the USB transport: ordinary records contain a
//! FlexRay message-buffer snapshot, while reserved slot IDs contain board
//! diagnostics. DERMOflexray deliberately implements no host-to-board command
//! encoder here so opening a live capture cannot transmit onto the vehicle bus
//! or pulse an ECU reset line.

pub const SYNC_0: u8 = 0x55;
pub const SYNC_1: u8 = 0xAA;
pub const BOARD_FRAME_LEN: usize = 36;
pub const BOARD_FLEXRAY_RX_CMD: u8 = 0x20;
pub const CURRENT_APP_BAUD: u32 = 921_600;

pub const RAW_DIAGNOSTIC_SLOT: u16 = 0x07F5;
pub const RAW_METADATA_SLOT: u16 = 0x07F6;
pub const RAW_DATA_SLOT: u16 = 0x07F7;
pub const START_TRIGGER_DIAGNOSTIC_SLOT: u16 = 0x07F8;
pub const TX_ISOLATION_DIAGNOSTIC_SLOT: u16 = 0x07F9;
pub const SLOT_COUNTER_DIAGNOSTIC_SLOT: u16 = 0x07FA;
pub const SLOT_STATUS_DIAGNOSTIC_SLOT: u16 = 0x07FB;
pub const SYNC_ID_DIAGNOSTIC_SLOT: u16 = 0x07FC;
pub const PROTOCOL_DIAGNOSTIC_SLOT: u16 = 0x07FD;
pub const CONTROL_STATUS_SLOT: u16 = 0x07FE;
pub const DIAGNOSTIC_SLOT: u16 = 0x07FF;

pub const HEADER_PREAMBLE_FLAG: u16 = 0x4000;
pub const HEADER_NON_NULL_FLAG: u16 = 0x2000;
/// Firmware set this bit when a pre-integration startup/null frame was recovered
/// from the controller's validated sync-ID table instead of a receive MB.
pub const SYNC_TABLE_OBSERVATION_FLAG: u16 = 0x8000;

pub fn checksum_add(bytes: &[u8]) -> u8 {
    bytes
        .iter()
        .fold(0u8, |sum, &value| sum.wrapping_add(value))
}

pub fn is_reserved_diagnostic_slot(slot_id: u16) -> bool {
    matches!(
        slot_id,
        RAW_DIAGNOSTIC_SLOT
            | RAW_METADATA_SLOT
            | RAW_DATA_SLOT
            | START_TRIGGER_DIAGNOSTIC_SLOT
            | TX_ISOLATION_DIAGNOSTIC_SLOT
            | SLOT_COUNTER_DIAGNOSTIC_SLOT
            | SLOT_STATUS_DIAGNOSTIC_SLOT
            | SYNC_ID_DIAGNOSTIC_SLOT
            | PROTOCOL_DIAGNOSTIC_SLOT
            | CONTROL_STATUS_SLOT
            | DIAGNOSTIC_SLOT
    )
}

/// One validated 36-byte record emitted by the current capture application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardFlexRayRxFrame {
    pub slot_id: u16,
    pub channel: u8,
    pub cycle: u8,
    pub payload_length_words: u8,
    pub header_crc: u16,
    pub header_flags: u16,
    pub slot_status: u16,
    /// Eight message-buffer payload words, little-endian on the UART wire.
    pub payload_words: [u16; 8],
}

impl BoardFlexRayRxFrame {
    pub fn is_diagnostic(&self) -> bool {
        is_reserved_diagnostic_slot(self.slot_id)
    }

    pub fn is_bus_frame(&self) -> bool {
        (1..=0x07FF).contains(&self.slot_id) && !self.is_diagnostic()
    }

    pub fn payload_word_count(&self) -> usize {
        usize::from(self.payload_length_words.min(8))
    }

    pub fn payload_words(&self) -> &[u16] {
        &self.payload_words[..self.payload_word_count()]
    }

    pub fn payload_preamble(&self) -> bool {
        (self.header_flags & HEADER_PREAMBLE_FLAG) != 0
    }

    pub fn non_null(&self) -> bool {
        (self.header_flags & HEADER_NON_NULL_FLAG) != 0
    }

    pub fn is_sync_table_observation(&self) -> bool {
        (self.header_flags & SYNC_TABLE_OBSERVATION_FLAG) != 0
    }
}

fn read_u16_le(frame: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([frame[offset], frame[offset + 1]])
}

fn read_payload_words(frame: &[u8]) -> [u16; 8] {
    let mut words = [0u16; 8];
    for (index, word) in words.iter_mut().enumerate() {
        *word = read_u16_le(frame, 15 + index * 2);
    }
    words
}

/// Parse one complete board record and validate sync, command, and checksum.
pub fn parse_board_frame(frame: &[u8]) -> Option<BoardFlexRayRxFrame> {
    if frame.len() != BOARD_FRAME_LEN
        || frame[0] != SYNC_0
        || frame[1] != SYNC_1
        || frame[2] != BOARD_FLEXRAY_RX_CMD
        || checksum_add(&frame[2..35]) != frame[35]
    {
        return None;
    }

    Some(BoardFlexRayRxFrame {
        slot_id: read_u16_le(frame, 3),
        channel: frame[5],
        cycle: frame[6],
        payload_length_words: frame[7],
        header_crc: read_u16_le(frame, 8) & 0x07FF,
        header_flags: read_u16_le(frame, 10),
        slot_status: read_u16_le(frame, 12),
        payload_words: read_payload_words(frame),
    })
}

/// Reassembles a byte stream and recovers after noise or corrupt records.
#[derive(Default)]
pub struct FlexteraStreamParser {
    buffer: Vec<u8>,
}

impl FlexteraStreamParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<BoardFlexRayRxFrame> {
        self.buffer.extend_from_slice(chunk);
        let mut records = Vec::new();

        loop {
            let Some(sync_offset) = find_sync(&self.buffer) else {
                // Keep a trailing 0x55 so a split 0x55/0xAA sync survives the
                // next read; all other bytes are known not to start a frame.
                if self.buffer.last() == Some(&SYNC_0) {
                    self.buffer.drain(..self.buffer.len().saturating_sub(1));
                } else {
                    self.buffer.clear();
                }
                break;
            };

            if sync_offset != 0 {
                self.buffer.drain(..sync_offset);
            }
            if self.buffer.len() < BOARD_FRAME_LEN {
                break;
            }

            if let Some(record) = parse_board_frame(&self.buffer[..BOARD_FRAME_LEN]) {
                records.push(record);
                self.buffer.drain(..BOARD_FRAME_LEN);
            } else {
                self.buffer.drain(..1);
            }
        }

        records
    }
}

fn find_sync(buffer: &[u8]) -> Option<usize> {
    buffer
        .windows(2)
        .position(|window| window == [SYNC_0, SYNC_1])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board_frame(
        slot_id: u16,
        payload_length_words: u8,
        payload_words: [u16; 8],
    ) -> [u8; BOARD_FRAME_LEN] {
        let mut frame = [0u8; BOARD_FRAME_LEN];
        frame[0] = SYNC_0;
        frame[1] = SYNC_1;
        frame[2] = BOARD_FLEXRAY_RX_CMD;
        frame[3..5].copy_from_slice(&slot_id.to_le_bytes());
        frame[5] = 0;
        frame[6] = 0x25;
        frame[7] = payload_length_words;
        frame[8..10].copy_from_slice(&0x0683u16.to_le_bytes());
        frame[10..12].copy_from_slice(&HEADER_NON_NULL_FLAG.to_le_bytes());
        frame[12..14].copy_from_slice(&0x0080u16.to_le_bytes());
        for (index, word) in payload_words.iter().enumerate() {
            let offset = 15 + index * 2;
            frame[offset..offset + 2].copy_from_slice(&word.to_le_bytes());
        }
        frame[35] = checksum_add(&frame[2..35]);
        frame
    }

    #[test]
    fn parses_current_message_buffer_record() {
        let words = [0x1234, 0xABCD, 3, 4, 5, 6, 7, 8];
        let parsed = parse_board_frame(&board_frame(0x03D, 8, words)).unwrap();

        assert_eq!(parsed.slot_id, 0x03D);
        assert_eq!(parsed.cycle, 0x25);
        assert_eq!(parsed.header_crc, 0x683);
        assert_eq!(parsed.slot_status, 0x80);
        assert_eq!(parsed.payload_words(), &words);
        assert!(parsed.non_null());
        assert!(parsed.is_bus_frame());
    }

    #[test]
    fn explicit_payload_length_preserves_trailing_zero_words() {
        let parsed = parse_board_frame(&board_frame(61, 8, [0; 8])).unwrap();
        assert_eq!(parsed.payload_word_count(), 8);
        assert_eq!(parsed.payload_words().len(), 8);
    }

    #[test]
    fn preserves_preintegration_sync_table_provenance() {
        let mut frame = board_frame(61, 8, [0; 8]);
        frame[10..12].copy_from_slice(&SYNC_TABLE_OBSERVATION_FLAG.to_le_bytes());
        frame[35] = checksum_add(&frame[2..35]);

        let parsed = parse_board_frame(&frame).unwrap();
        assert!(parsed.is_sync_table_observation());
        assert!(!parsed.non_null());
        assert!(parsed.is_bus_frame());
    }

    #[test]
    fn identifies_board_diagnostics_without_turning_them_into_bus_frames() {
        let parsed = parse_board_frame(&board_frame(DIAGNOSTIC_SLOT, 8, [0; 8])).unwrap();
        assert!(parsed.is_diagnostic());
        assert!(!parsed.is_bus_frame());
    }

    #[test]
    fn rejects_bad_checksum() {
        let mut frame = board_frame(61, 8, [0; 8]);
        frame[20] ^= 0x80;
        assert!(parse_board_frame(&frame).is_none());
    }

    #[test]
    fn stream_parser_handles_split_sync_and_recovers_after_corruption() {
        let good = board_frame(61, 8, [1, 2, 3, 4, 5, 6, 7, 8]);
        let mut bad = board_frame(40, 8, [0; 8]);
        bad[35] ^= 1;

        let mut parser = FlexteraStreamParser::new();
        assert!(parser.push(&[0x99, 0x55]).is_empty());

        let mut tail = vec![0xAA];
        tail.extend_from_slice(&bad[2..]);
        tail.extend_from_slice(&good);
        let records = parser.push(&tail);

        assert_eq!(records.len(), 1);
        assert_eq!(records[0].slot_id, 61);
    }
}
