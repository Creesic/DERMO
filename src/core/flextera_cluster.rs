//! FlexTera two-node demo cluster parameters (UNIFIED driver `transmit_receive` example).
//!
//! Source: `docs/unified-driver.md` and `docs/firmware-node1.md` / `firmware-node2.md`.

/// Shared FlexRay protocol parameters for the FlexTera dev-board two-node demo.
#[derive(Debug, Clone, Copy)]
pub struct FlexTeraClusterParams {
    pub g_macro_per_cycle: u16,
    pub g_number_of_static_slots: u16,
    pub g_number_of_minislots: u16,
    pub gd_static_slot: u16,
    pub g_payload_length_static: u8,
    pub p_key_slot_id_node1: u16,
    pub p_key_slot_header_crc_node1: u16,
    pub p_key_slot_id_node2: u16,
    pub p_key_slot_header_crc_node2: u16,
    pub uart_baud_rate: u32,
}

impl FlexTeraClusterParams {
    pub const DEMO: Self = Self {
        g_macro_per_cycle: 5000,
        g_number_of_static_slots: 60,
        g_number_of_minislots: 22,
        gd_static_slot: 50,
        g_payload_length_static: 16,
        p_key_slot_id_node1: 1,
        p_key_slot_header_crc_node1: 242,
        p_key_slot_id_node2: 4,
        p_key_slot_header_crc_node2: 1747,
        uart_baud_rate: 115_200,
    };

    /// BMW N63 inter-DME FlexRay bus (Bank1 Master ↔ Bank2 Slave).
    ///
    /// Derived from firmware 8AC9795B.bin (TC1797 ERAY registers at 0x80033B14).
    /// gdStaticSlot≈39 is estimated from OCS=3628 MT / 91 slots.
    /// Key slots are the lowest observed static slots (19=Master TX, 40=Slave TX Ch A);
    /// whether they carry sync+startup frames is not yet confirmed from firmware.
    pub const N63_INTER_DME: Self = Self {
        g_macro_per_cycle: 5000,
        g_number_of_static_slots: 91,
        g_number_of_minislots: 0,
        gd_static_slot: 39,
        g_payload_length_static: 8,
        p_key_slot_id_node1: 19,
        p_key_slot_header_crc_node1: 302, // flexray_header_crc11(true,true,19,8)
        p_key_slot_id_node2: 40,
        p_key_slot_header_crc_node2: 893, // flexray_header_crc11(true,true,40,8)
        uart_baud_rate: 921_600,
    };
}
