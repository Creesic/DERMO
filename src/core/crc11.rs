//! FlexRay static-segment header CRC-11 (Freescale `crc11compute` tool algorithm).
//!
//! See `docs/crc11-header.md` in the repo root.

/// Compute the 11-bit FlexRay frame header CRC from header fields.
///
/// `payload_len` is the payload length in **16-bit words** (same as the MCU driver).
pub fn flexray_header_crc11(sync: bool, startup: bool, frame_id: u16, payload_len: u8) -> u16 {
    let header_word: u32 = ((sync as u32) << 19)
        | ((startup as u32) << 18)
        | ((frame_id as u32) << 7)
        | (payload_len as u32);

    let mut crc: u32 = 0x01A;
    for i in (0..20).rev() {
        let feedback = crc >> 10;
        crc <<= 1;
        if feedback != ((header_word >> i) & 1) {
            crc ^= 0xB85;
        }
        crc &= 0x7FF;
    }
    crc as u16
}

/// Recover the sync/startup header bits by matching the received CRC-11.
pub fn infer_flexray_header_flags(
    frame_id: u16,
    payload_len: u8,
    expected_crc: u16,
) -> Option<(bool, bool)> {
    for sync in [false, true] {
        for startup in [false, true] {
            if flexray_header_crc11(sync, startup, frame_id, payload_len) == expected_crc {
                return Some((sync, startup));
            }
        }
    }
    None
}

/// Calculate the channel-dependent 24-bit FlexRay frame CRC.
#[allow(clippy::too_many_arguments)]
pub fn flexray_frame_crc24(
    channel: u8,
    payload_preamble: bool,
    non_null: bool,
    sync: bool,
    startup: bool,
    frame_id: u16,
    payload_len: u8,
    header_crc: u16,
    cycle: u8,
    payload: &[u8],
) -> u32 {
    let header = ((payload_preamble as u64) << 38)
        | ((non_null as u64) << 37)
        | ((sync as u64) << 36)
        | ((startup as u64) << 35)
        | (((frame_id as u64) & 0x07FF) << 24)
        | (((payload_len as u64) & 0x7F) << 17)
        | (((header_crc as u64) & 0x07FF) << 6)
        | ((cycle as u64) & 0x3F);

    let mut crc = if channel == 1 { 0xABCDEF } else { 0xFEDCBA };
    for bit in (0..=39).rev() {
        crc = feed_frame_crc_bit(crc, ((header >> bit) & 1) as u32);
    }
    for &value in payload {
        for bit in (0..=7).rev() {
            crc = feed_frame_crc_bit(crc, u32::from((value >> bit) & 1));
        }
    }
    crc
}

fn feed_frame_crc_bit(mut crc: u32, bit: u32) -> u32 {
    let feedback = bit ^ ((crc >> 23) & 1);
    crc = (crc << 1) & 0xFF_FFFF;
    if feedback != 0 {
        crc ^= 0x5D6DCB;
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node1_key_slot_crc() {
        // Driver config uses 16-word static payload (`Fr_transmit_data(..., 0x10)`).
        assert_eq!(flexray_header_crc11(true, true, 1, 16), 242);
    }

    #[test]
    fn node2_key_slot_crc() {
        // Key slot 4 on Node2: sync + startup, 16-word static payload (driver config).
        assert_eq!(flexray_header_crc11(true, true, 4, 16), 1747);
    }

    #[test]
    fn rigol_slot_61_reference_crc() {
        assert_eq!(flexray_header_crc11(true, true, 0x03D, 8), 0x683);
        assert_eq!(
            infer_flexray_header_flags(0x03D, 8, 0x683),
            Some((true, true))
        );
        assert_eq!(
            flexray_frame_crc24(0, false, false, true, true, 0x03D, 8, 0x683, 0x25, &[0; 16],),
            0xF55272
        );
    }
}
