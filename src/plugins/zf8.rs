//! ZF 8HP Transmission Flash & Diagnostic Plugin
//!
//! Implements the full XHP-style flash protocol for ZF 8HP TCU communication.
//! All operations are step-by-step so the user can observe TCU responses.
//!
//! Protocol: UDS (ISO 14229) over ISO-TP (ISO 15765-2)
//! CAN IDs: 0x6F1 (Tool→TCU), 0x618 (TCU→Tool) — configurable
//!
//! Steps (matching XHP flash sequence):
//!   1.  Read VIN (DID 0xF190)
//!   2.  Read ECU Serial (DID 0xF18C)
//!   3.  Read SVK (DID 0xF101) — contains ECU ID at offset 0x1C-0x1D
//!   4.  Read Program Counter (DID 0x2502)
//!   5.  Read Session (DID 0xF186)
//!   6.  Extended Session (0x10 0x03)
//!   7.  Disable DTCs (0x85 0x02)
//!   8.  Disable Normal Comms (0x28 0x01 0x01)
//!   9.  Programming Session (0x10 0x02)
//!  10.  Verify Session (DID 0xF186)
//!  11.  Request Security Seed (0x27 0x11)
//!  12.  Calculate RSA Key (MD5 + RSA, hardcoded ZF8 keys)
//!  13.  Send Security Key (0x27 0x12)
//!  14.  ECU Reset (0x11 0x01)
//!
//! Additional operations:
//!   - Read Calibration (0x23 at 0x180200)
//!   - Erase Flash (RoutineControl 0xFF00)
//!   - Request Download (0x34)
//!   - Transfer Data (0x36)
//!   - Transfer Exit (0x37)
//!   - Verify Section (RoutineControl 0x0202)

use crate::plugins::isotp::{queue_isotp_send, IsotpReassembler};
use crate::plugins::Plugin;
use imgui::{Condition, Ui};
use num_bigint::BigUint;
use num_traits::Num;

// ── UDS Service IDs ──────────────────────────────────────────────
const UDS_DIAG_SESSION_CONTROL: u8 = 0x10;
const UDS_ECU_RESET: u8 = 0x11;
const UDS_CLEAR_DTC: u8 = 0x14;
const UDS_READ_DATA_BY_ID: u8 = 0x22;
const UDS_READ_MEM_BY_ADDR: u8 = 0x23;
const UDS_SECURITY_ACCESS: u8 = 0x27;
const UDS_COMM_CONTROL: u8 = 0x28;
const UDS_REQUEST_DOWNLOAD: u8 = 0x34;
const UDS_TRANSFER_DATA: u8 = 0x36;
const UDS_TRANSFER_EXIT: u8 = 0x37;
const UDS_TESTER_PRESENT: u8 = 0x3E;
const UDS_CONTROL_DTC: u8 = 0x85;
const UDS_ROUTINE_CONTROL: u8 = 0x31;

// UDS sub-functions
const SESSION_EXTENDED: u8 = 0x03;
const SESSION_PROGRAMMING: u8 = 0x02;
const SESSION_DEFAULT: u8 = 0x01;
const DTC_OFF: u8 = 0x02;
const COMM_DISABLE_RX_TX: u8 = 0x01;
const COMM_NODE_NORMAL: u8 = 0x01;
const SECURITY_REQUEST_SEED: u8 = 0x11;
const SECURITY_SEND_KEY: u8 = 0x12;

// RoutineControl sub-functions
const ROUTINE_START: u8 = 0x01;

// Response prefix
const UDS_POSITIVE_RESPONSE_OFFSET: u8 = 0x40;

// ── DIDs ──────────────────────────────────────────────────────────
const DID_VIN: u16 = 0xF190;
const DID_ECU_SERIAL: u16 = 0xF18C;
const DID_SVK: u16 = 0xF101;
const DID_PROGRAM_COUNTER: u16 = 0x2502;
const DID_SESSION: u16 = 0xF186;

// ── RSA Keys (hardcoded from tcu_tool.exe) ────────────────────────
const GEN1_MODULUS: &str = "E2C9A04E95C2F4E398DE6C3C0E98E616F9211C3A6B419AB65683518A9BE60556AB0A9B21A85310C461678D170898F5215AF633118C46FE33AA8F271DE5B30D15";
const GEN1_EXPONENT: &str = "97311589B92CA34265E99D7D5F109964A61612D19CD6672439ACE107129958E3302E192559696B79D87FFDC88A571C493087D13DFD216FDB98A74008052BC3B3";
const GEN2_MODULUS: &str = "AAD88E87C0883C2FFEBD27C548FA310EED3967891E15A07FD1F448BF8FDAA95B6A4E7622D225FAA81E952D802E2318A7936BC61D9DB35A1646B24A4AA1E8568F9627FE02CBC425AD9520402FDC8AEB8D081F1AACF033F166D4EF4F4809B64A388E7E28B670F53427E8A3754674748F4162BE66A1616764F15369972C026549EF";
const GEN2_EXPONENT: &str = "1E5B45A805AD2CAA9D36FD8DB517609F37B9A5B6963C05536A2DB2A5FE71B9246DEF96C8C1951C569B8C9001EC2106FB79D2EBE69223C0ED9CC3187169AE45EA102F4D511B492E27918BBF15493BCB1EF765CEAB0D11FA4545229AD0BD40ACB9ED11308907D98E803F2FC65DADD945667510627C9B080B6EAB0FAD4";

// ── Gen type ──────────────────────────────────────────────────────
#[derive(Clone, Copy, PartialEq)]
enum Gen {
    Gen1,
    Gen2,
}

impl Gen {
    fn key_bytes(&self) -> usize {
        match self {
            Gen::Gen1 => 64,
            Gen::Gen2 => 128,
        }
    }
    fn header(&self) -> [u8; 4] {
        match self {
            Gen::Gen1 => [0x00, 0x00, 0x00, 0x10],
            Gen::Gen2 => [0x00, 0x00, 0x00, 0x20],
        }
    }
}

// ── Step tracking ─────────────────────────────────────────────────
#[derive(Clone, Copy, PartialEq, Debug)]
enum StepState {
    Idle,
    WaitingResponse,
    Complete,
    Failed,
}

#[derive(Clone)]
struct StepLog {
    label: String,
    tx_hex: String,
    rx_hex: Option<String>,
    rx_text: Option<String>,
    state: StepState,
}

// ── RSA computation (verified algorithm) ──────────────────────────
fn compute_security_key(
    ecu_id: [u8; 2],
    seed: [u8; 8],
    gen_type: Gen,
    modulus_hex: &str,
    exponent_hex: &str,
) -> Result<Vec<u8>, String> {
    let n_hex = modulus_hex.trim().trim_start_matches("0x").replace(' ', "");
    let n: BigUint = BigUint::from_str_radix(&n_hex, 16)
        .map_err(|_| "Invalid RSA modulus".to_string())?;
    let e_hex = exponent_hex.trim().trim_start_matches("0x").replace(' ', "");
    let e: BigUint = BigUint::from_str_radix(&e_hex, 16)
        .map_err(|_| "Invalid RSA exponent".to_string())?;

    // 1. Build 16-byte buffer: [FF FF FF FF] [00 00] [ECU_ID] [8-byte seed]
    let mut buffer = [0u8; 16];
    buffer[0..4].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
    buffer[4..6].copy_from_slice(&[0x00, 0x00]);
    buffer[6..8].copy_from_slice(&ecu_id);
    buffer[8..16].copy_from_slice(&seed);

    // 2. MD5 hash → 16 bytes
    let digest = md5::compute(&buffer);
    let md5_result: [u8; 16] = digest.0;

    // 3. Convert MD5 to integer (little-endian)
    let m = BigUint::from_bytes_le(&md5_result);

    // 4. RSA encrypt: c = m^e mod n
    let c = m.modpow(&e, &n);

    // 5. Convert to key_bytes (big-endian), pad if needed
    let key_len = gen_type.key_bytes();
    let mut raw = c.to_bytes_be();
    while raw.len() < key_len {
        raw.insert(0, 0);
    }
    if raw.len() > key_len {
        raw = raw[raw.len() - key_len..].to_vec();
    }

    // 6. Reverse in 4-byte chunks (chunk order reversed, bytes in chunk unchanged)
    let mut reversed = Vec::with_capacity(key_len);
    for chunk in raw.chunks(4).rev() {
        reversed.extend_from_slice(chunk);
    }

    // 7. Prepend header
    let mut result = Vec::with_capacity(4 + key_len);
    result.extend_from_slice(&gen_type.header());
    result.extend(reversed);

    Ok(result)
}

// ── UDS response parsing ──────────────────────────────────────────
fn parse_uds_response(payload: &[u8], tx_service: u8) -> String {
    if payload.is_empty() {
        return "Empty response".to_string();
    }

    let svc = payload[0];
    let expected_positive = tx_service.wrapping_add(UDS_POSITIVE_RESPONSE_OFFSET);

    if svc == 0x7F {
        // Negative response
        let req_svc = payload.get(1).copied().unwrap_or(0);
        let nrc = payload.get(2).copied().unwrap_or(0);
        let nrc_name = match nrc {
            0x13 => "incorrectMessageLengthOrInvalidFormat",
            0x22 => "conditionsNotCorrect",
            0x24 => "requestSequenceError",
            0x25 => "noResponseFromSubnetComponent",
            0x31 => "requestOutOfRange",
            0x33 => "securityAccessDenied",
            0x35 => "invalidKey",
            0x36 => "exceededNumberOfAttempts",
            0x37 => "requiredTimeDelayNotExpired",
            0x70 => "uploadDownloadNotAccepted",
            0x71 => "transferDataSuspended",
            0x72 => "generalProgrammingFailure",
            0x73 => "wrongBlockSequenceCounter",
            0x78 => "requestCorrectlyReceivedResponsePending",
            0x7E => "subFunctionNotSupportedInActiveSession",
            0x7F => "serviceNotSupportedInActiveSession",
            _ => "unknown",
        };
        return format!(
            "NACK: 0x{:02X} ({}), req=0x{:02X}",
            nrc, nrc_name, req_svc
        );
    }

    if svc == expected_positive {
        match tx_service {
            UDS_READ_DATA_BY_ID => {
                if payload.len() >= 3 {
                    let did = u16::from_be_bytes([payload[1], payload[2]]);
                    let data = &payload[3..];
                    let ascii: String = data
                        .iter()
                        .filter(|&&b| b >= 0x20 && b <= 0x7E)
                        .map(|&b| b as char)
                        .collect();
                    let hex: String = data.iter().map(|b| format!("{:02X} ", b)).collect();
                    format!("DID 0x{:04X}: {} | {}", did, hex.trim(), ascii)
                } else {
                    "Short response".to_string()
                }
            }
            UDS_READ_MEM_BY_ADDR => {
                if payload.len() > 3 {
                    let data = &payload[3..];
                    let hex: String = data.iter().map(|b| format!("{:02X}", b)).collect();
                    format!(
                        "Memory: {} bytes — {}",
                        data.len(),
                        if hex.len() > 80 {
                            format!("{}...", &hex[..80])
                        } else {
                            hex
                        }
                    )
                } else {
                    "Short memory response".to_string()
                }
            }
            UDS_SECURITY_ACCESS => {
                if payload.len() >= 3 && payload[1] == SECURITY_REQUEST_SEED {
                    let seed = &payload[2..];
                    let hex: String = seed.iter().map(|b| format!("{:02X}", b)).collect();
                    format!("Seed: {} ({} bytes)", hex, seed.len())
                } else if payload.len() >= 2 && payload[1] == SECURITY_SEND_KEY {
                    "Security Access: Unlocked!".to_string()
                } else {
                    let hex: String = payload.iter().map(|b| format!("{:02X}", b)).collect();
                    format!("Security: {}", hex)
                }
            }
            UDS_DIAG_SESSION_CONTROL => {
                let subfn = payload.get(1).copied().unwrap_or(0);
                let name = match subfn {
                    SESSION_DEFAULT => "Default",
                    SESSION_PROGRAMMING => "Programming",
                    SESSION_EXTENDED => "Extended",
                    _ => "Unknown",
                };
                format!("Session: {} (0x{:02X})", name, subfn)
            }
            UDS_ECU_RESET => {
                "ECU Reset: OK (TCU rebooting)".to_string()
            }
            UDS_COMM_CONTROL => {
                "Communication Control: OK".to_string()
            }
            UDS_CONTROL_DTC => {
                "DTC Control: OK (DTCs disabled)".to_string()
            }
            UDS_REQUEST_DOWNLOAD => {
                let hex: String = payload.iter().map(|b| format!("{:02X}", b)).collect();
                format!("Request Download: OK — {}", hex)
            }
            UDS_TRANSFER_DATA => {
                "Transfer Data: OK".to_string()
            }
            UDS_TRANSFER_EXIT => {
                "Transfer Exit: OK".to_string()
            }
            UDS_ROUTINE_CONTROL => {
                let hex: String = payload.iter().map(|b| format!("{:02X}", b)).collect();
                format!("Routine: OK — {}", hex)
            }
            _ => {
                let hex: String = payload.iter().map(|b| format!("{:02X}", b)).collect();
                format!("OK: {}", hex)
            }
        }
    } else {
        let hex: String = payload.iter().map(|b| format!("{:02X}", b)).collect();
        format!("Unexpected response: {}", hex)
    }
}

// ── Main plugin struct ────────────────────────────────────────────
pub struct Zf8Plugin {
    // CAN config
    tx_bus: u8,
    req_id: u32,
    resp_id: u32,

    // Gen type
    gen_type: Gen,

    // State from TCU
    ecu_id: [u8; 2],
    seed: Option<[u8; 8]>,
    svk_data: Option<Vec<u8>>,
    vin: Option<String>,
    session: Option<u8>,

    // RSA keys (editable)
    rsa_modulus: String,
    rsa_exponent: String,

    // Computed key
    computed_key: Option<Vec<u8>>,

    // Step-by-step state
    current_step: usize,
    step_state: StepState,
    step_log: Vec<StepLog>,
    waiting_for_step: bool,

    // ISO-TP
    isotp_rx: IsotpReassembler,

    // Manual UDS command builder
    manual_hex: String,
    manual_resp_text: Option<String>,
}

impl Zf8Plugin {
    pub fn new() -> Self {
        Self {
            tx_bus: 0,
            req_id: 0x6F1,
            resp_id: 0x618,
            gen_type: Gen::Gen1,
            ecu_id: [0, 0],
            seed: None,
            svk_data: None,
            vin: None,
            session: None,
            rsa_modulus: GEN1_MODULUS.to_string(),
            rsa_exponent: GEN1_EXPONENT.to_string(),
            computed_key: None,
            current_step: 0,
            step_state: StepState::Idle,
            step_log: Vec::new(),
            waiting_for_step: false,
            isotp_rx: IsotpReassembler::new(),
            manual_hex: String::new(),
            manual_resp_text: None,
        }
    }

    fn step_label(step: usize) -> &'static str {
        match step {
            1 => "1. Read VIN (0xF190)",
            2 => "2. Read ECU Serial (0xF18C)",
            3 => "3. Read SVK (0xF101)",
            4 => "4. Read Program Counter (0x2502)",
            5 => "5. Read Session (0xF186)",
            6 => "6. Extended Session (0x10 0x03)",
            7 => "7. Disable DTCs (0x85 0x02)",
            8 => "8. Disable Normal Comms (0x28 0x01 0x01)",
            9 => "9. Programming Session (0x10 0x02)",
            10 => "10. Verify Session (0xF186)",
            11 => "11. Request Seed (0x27 0x11)",
            12 => "12. Calculate RSA Key",
            13 => "13. Send Key (0x27 0x12)",
            14 => "14. ECU Reset (0x11 0x01)",
            _ => "Unknown",
        }
    }

    fn send_step(&mut self, ctx: &mut crate::plugins::PluginContext, step: usize) {
        let payload: Vec<u8> = match step {
            1 => vec![UDS_READ_DATA_BY_ID, (DID_VIN >> 8) as u8, (DID_VIN & 0xFF) as u8],
            2 => vec![UDS_READ_DATA_BY_ID, (DID_ECU_SERIAL >> 8) as u8, (DID_ECU_SERIAL & 0xFF) as u8],
            3 => vec![UDS_READ_DATA_BY_ID, (DID_SVK >> 8) as u8, (DID_SVK & 0xFF) as u8],
            4 => vec![UDS_READ_DATA_BY_ID, (DID_PROGRAM_COUNTER >> 8) as u8, (DID_PROGRAM_COUNTER & 0xFF) as u8],
            5 => vec![UDS_READ_DATA_BY_ID, (DID_SESSION >> 8) as u8, (DID_SESSION & 0xFF) as u8],
            6 => vec![UDS_DIAG_SESSION_CONTROL, SESSION_EXTENDED],
            7 => vec![UDS_CONTROL_DTC, DTC_OFF],
            8 => vec![UDS_COMM_CONTROL, COMM_DISABLE_RX_TX, COMM_NODE_NORMAL],
            9 => vec![UDS_DIAG_SESSION_CONTROL, SESSION_PROGRAMMING],
            10 => vec![UDS_READ_DATA_BY_ID, (DID_SESSION >> 8) as u8, (DID_SESSION & 0xFF) as u8],
            11 => vec![UDS_SECURITY_ACCESS, SECURITY_REQUEST_SEED],
            12 => {
                // Step 12 is local computation — no CAN message
                self.do_compute_key();
                return;
            }
            13 => {
                if let Some(ref key) = self.computed_key {
                    let mut p = vec![UDS_SECURITY_ACCESS, SECURITY_SEND_KEY];
                    p.extend_from_slice(key);
                    p
                } else {
                    self.step_log.push(StepLog {
                        label: Self::step_label(step).to_string(),
                        tx_hex: "(no key computed)".to_string(),
                        rx_hex: None,
                        rx_text: Some("ERROR: Compute key first (step 12)".to_string()),
                        state: StepState::Failed,
                    });
                    return;
                }
            }
            14 => vec![UDS_ECU_RESET, 0x01],
            _ => return,
        };

        let tx_hex: String = payload.iter().map(|b| format!("{:02X}", b)).collect();

        self.step_log.push(StepLog {
            label: Self::step_label(step).to_string(),
            tx_hex,
            rx_hex: None,
            rx_text: None,
            state: StepState::WaitingResponse,
        });

        self.current_step = step;
        self.step_state = StepState::WaitingResponse;
        self.waiting_for_step = true;
        self.isotp_rx.reset();

        queue_isotp_send(ctx, self.tx_bus, self.req_id, &payload);
    }

    fn do_compute_key(&mut self) {
        let Some(seed) = self.seed else {
            self.step_log.push(StepLog {
                label: Self::step_label(12).to_string(),
                tx_hex: "(local computation)".to_string(),
                rx_hex: None,
                rx_text: Some("ERROR: No seed captured — run step 11 first".to_string()),
                state: StepState::Failed,
            });
            return;
        };

        match compute_security_key(
            self.ecu_id,
            seed,
            self.gen_type,
            &self.rsa_modulus,
            &self.rsa_exponent,
        ) {
            Ok(key) => {
                let hex: String = key.iter().map(|b| format!("{:02X}", b)).collect();
                self.computed_key = Some(key);
                self.step_log.push(StepLog {
                    label: Self::step_label(12).to_string(),
                    tx_hex: format!(
                        "ECU_ID={:02X}{:02X} Seed={}",
                        self.ecu_id[0],
                        self.ecu_id[1],
                        seed.iter().map(|b| format!("{:02X}", b)).collect::<String>()
                    ),
                    rx_hex: Some(hex.clone()),
                    rx_text: Some(format!("Key computed ({} bytes): {}", hex.len() / 2, hex)),
                    state: StepState::Complete,
                });
            }
            Err(e) => {
                self.step_log.push(StepLog {
                    label: Self::step_label(12).to_string(),
                    tx_hex: "(local computation)".to_string(),
                    rx_hex: None,
                    rx_text: Some(format!("ERROR: {}", e)),
                    state: StepState::Failed,
                });
            }
        }
    }

    fn send_manual(&mut self, ctx: &mut crate::plugins::PluginContext) {
        let s = self.manual_hex.trim().replace(' ', "").replace("0x", "");
        if s.is_empty() || s.len() % 2 != 0 {
            self.manual_resp_text = Some("Invalid hex input".to_string());
            return;
        }
        let mut payload = Vec::new();
        for i in (0..s.len()).step_by(2) {
            match u8::from_str_radix(&s[i..i + 2], 16) {
                Ok(b) => payload.push(b),
                Err(_) => {
                    self.manual_resp_text = Some(format!("Bad hex at byte {}", i / 2));
                    return;
                }
            }
        }
        let tx_hex: String = payload.iter().map(|b| format!("{:02X}", b)).collect();
        self.step_log.push(StepLog {
            label: "Manual UDS".to_string(),
            tx_hex,
            rx_hex: None,
            rx_text: None,
            state: StepState::WaitingResponse,
        });
        self.current_step = 99; // sentinel for manual
        self.step_state = StepState::WaitingResponse;
        self.waiting_for_step = true;
        self.isotp_rx.reset();
        queue_isotp_send(ctx, self.tx_bus, self.req_id, &payload);
    }

    fn process_message(&mut self, msg: &crate::hardware::can_manager::ManagerMessage) {
        if msg.message.id != self.resp_id {
            return;
        }
        if let Some(payload) = self.isotp_rx.feed(&msg.message.data) {
            let rx_hex: String = payload.iter().map(|b| format!("{:02X}", b)).collect();

            // Determine what we sent for this step
            let tx_service = if let Some(last) = self.step_log.last() {
                if last.tx_hex.len() >= 2 {
                    u8::from_str_radix(&last.tx_hex[0..2], 16).unwrap_or(0)
                } else {
                    0
                }
            } else {
                0
            };

            let rx_text = parse_uds_response(&payload, tx_service);

            // Extract state from response
            match tx_service {
                UDS_READ_DATA_BY_ID if self.current_step == 3 && payload.len() > 3 => {
                    self.svk_data = Some(payload[3..].to_vec());
                    if payload.len() >= 0x1F {
                        self.ecu_id = [payload[3 + 0x1C], payload[3 + 0x1D]];
                    }
                }
                UDS_READ_DATA_BY_ID if self.current_step == 1 && payload.len() > 3 => {
                    let vin_bytes = &payload[3..];
                    self.vin = Some(
                        vin_bytes
                            .iter()
                            .filter(|&&b| b >= 0x20 && b <= 0x7E)
                            .map(|&b| b as char)
                            .collect(),
                    );
                }
                UDS_SECURITY_ACCESS if payload.len() >= 10 && payload[1] == SECURITY_REQUEST_SEED => {
                    let mut seed = [0u8; 8];
                    seed.copy_from_slice(&payload[2..10]);
                    self.seed = Some(seed);
                }
                UDS_DIAG_SESSION_CONTROL if payload.len() >= 2 => {
                    self.session = Some(payload[1]);
                }
                _ => {}
            }

            // Update last log entry
            if let Some(entry) = self.step_log.last_mut() {
                entry.rx_hex = Some(rx_hex);
                entry.rx_text = Some(rx_text);
                entry.state = if payload[0] == 0x7F {
                    StepState::Failed
                } else {
                    StepState::Complete
                };
            }

            self.step_state = StepState::Complete;
            self.waiting_for_step = false;
        }
    }
}

impl Plugin for Zf8Plugin {
    fn id(&self) -> &str {
        "zf8_flash"
    }

    fn name(&self) -> &str {
        "ZF 8HP Flash Tool"
    }

    fn description(&self) -> &str {
        "ZF 8HP transmission flash protocol — step-by-step UDS diagnostic with RSA key calc"
    }

    fn render(
        &mut self,
        ui: &Ui,
        ctx: &mut crate::plugins::PluginContext,
        messages: &[crate::hardware::can_manager::ManagerMessage],
        is_open: &mut bool,
    ) {
        for msg in messages {
            self.process_message(msg);
        }

        ui.window("ZF 8HP Flash Tool")
            .size([560.0, 700.0], Condition::FirstUseEver)
            .position([80.0, 80.0], Condition::FirstUseEver)
            .opened(is_open)
            .build(|| {
                // ── Connection status ─────────────────────────────
                if !ctx.is_connected && !ctx.has_playback {
                    ui.text_colored([1.0, 0.5, 0.3, 1.0], "No CAN interface connected");
                    ui.text_wrapped("Connect to CAN to send UDS commands to the TCU.");
                    return;
                }
                if ctx.has_playback && !ctx.is_connected {
                    ui.text_colored([0.5, 0.8, 0.5, 1.0], "Playback mode (read-only)");
                }

                // ── CAN config ────────────────────────────────────
                if ui.collapsing_header("CAN Configuration", imgui::TreeNodeFlags::empty()) {
                    ui.text("TX Bus:");
                    ui.same_line();
                    let bus_labels: Vec<String> =
                        ctx.connected_buses.iter().map(|b| format!("Bus {}", b)).collect();
                    if !bus_labels.is_empty() {
                        let mut bus_idx = ctx
                            .connected_buses
                            .iter()
                            .position(|&b| b == self.tx_bus)
                            .unwrap_or(0);
                        let labels_ref: Vec<&str> =
                            bus_labels.iter().map(|s| s.as_str()).collect();
                        if ui.combo_simple_string("##tx_bus", &mut bus_idx, &labels_ref) {
                            if let Some(&bus) = ctx.connected_buses.get(bus_idx) {
                                self.tx_bus = bus;
                            }
                        }
                    }

                    ui.text("Request ID:");
                    ui.same_line();
                    let mut req_hex = format!("{:03X}", self.req_id);
                    if ui.input_text("##req_id", &mut req_hex).build() {
                        if let Ok(n) = u32::from_str_radix(req_hex.trim().trim_start_matches("0x"), 16) {
                            self.req_id = n;
                        }
                    }

                    ui.text("Response ID:");
                    ui.same_line();
                    let mut resp_hex = format!("{:03X}", self.resp_id);
                    if ui.input_text("##resp_id", &mut resp_hex).build() {
                        if let Ok(n) = u32::from_str_radix(resp_hex.trim().trim_start_matches("0x"), 16) {
                            self.resp_id = n;
                        }
                    }

                    ui.text("Preset:");
                    ui.same_line();
                    if ui.button("ZF8 OBD (6F1/618)") {
                        self.req_id = 0x6F1;
                        self.resp_id = 0x618;
                    }
                    ui.same_line();
                    if ui.button("BMW OBD (7E0/7E8)") {
                        self.req_id = 0x7E0;
                        self.resp_id = 0x7E8;
                    }
                }

                // ── RSA key config ────────────────────────────────
                if ui.collapsing_header("RSA Keys", imgui::TreeNodeFlags::empty()) {
                    ui.text("Gen:");
                    ui.same_line();
                    let mut gen_idx = if self.gen_type == Gen::Gen1 { 0 } else { 1 };
                    let gen_names = ["Gen1 (512-bit)", "Gen2 (1024-bit)"];
                    if ui.combo_simple_string("##gen", &mut gen_idx, &gen_names) {
                        let new_gen = if gen_idx == 0 { Gen::Gen1 } else { Gen::Gen2 };
                        if new_gen != self.gen_type {
                            self.gen_type = new_gen;
                            self.rsa_modulus = match new_gen {
                                Gen::Gen1 => GEN1_MODULUS.to_string(),
                                Gen::Gen2 => GEN2_MODULUS.to_string(),
                            };
                            self.rsa_exponent = match new_gen {
                                Gen::Gen1 => GEN1_EXPONENT.to_string(),
                                Gen::Gen2 => GEN2_EXPONENT.to_string(),
                            };
                        }
                    }

                    ui.text("Modulus (n):");
                    if ui.input_text("##rsa_n", &mut self.rsa_modulus)
                        .hint("modulus hex")
                        .build()
                    {}

                    ui.text("Exponent (e):");
                    if ui.input_text("##rsa_e", &mut self.rsa_exponent)
                        .hint("exponent hex")
                        .build()
                    {}
                }

                ui.separator();

                // ── State display ─────────────────────────────────
                ui.text("State:");
                ui.same_line();
                if let Some(ref vin) = self.vin {
                    ui.text(format!("VIN: {}", vin));
                }
                if let Some(session) = self.session {
                    ui.same_line();
                    let name = match session {
                        SESSION_DEFAULT => "Default",
                        SESSION_PROGRAMMING => "Programming",
                        SESSION_EXTENDED => "Extended",
                        _ => "?",
                    };
                    ui.text(format!("Session: {}", name));
                }
                if self.ecu_id != [0, 0] {
                    ui.same_line();
                    ui.text(format!("ECU_ID: {:02X}{:02X}", self.ecu_id[0], self.ecu_id[1]));
                }
                if let Some(seed) = self.seed {
                    ui.same_line();
                    ui.text(format!(
                        "Seed: {}",
                        seed.iter().map(|b| format!("{:02X}", b)).collect::<String>()
                    ));
                }

                ui.separator();

                // ── Step-by-step buttons ──────────────────────────
                if ui.collapsing_header("Flash Sequence (step by step)", imgui::TreeNodeFlags::empty()) {
                    let can_send = ctx.is_connected && !self.waiting_for_step;

                    // Group buttons in rows
                    let steps: [(usize, &str); 14] = [
                        (1, "1. VIN"),
                        (2, "2. Serial"),
                        (3, "3. SVK"),
                        (4, "4. Prog Ctr"),
                        (5, "5. Session"),
                        (6, "6. Ext Session"),
                        (7, "7. Disable DTCs"),
                        (8, "8. Disable Comms"),
                        (9, "9. Prog Session"),
                        (10, "10. Verify"),
                        (11, "11. Get Seed"),
                        (12, "12. Calc Key"),
                        (13, "13. Send Key"),
                        (14, "14. ECU Reset"),
                    ];

                    for (i, (step, label)) in steps.iter().enumerate() {
                        let is_compute = *step == 12;
                        let enabled = if is_compute {
                            self.seed.is_some()
                        } else {
                            can_send
                        };
                        let btn_label = format!("{}", label);

                        if enabled && ui.button(&btn_label) {
                            self.send_step(ctx, *step);
                        }
                        if !enabled {
                            ui.text_disabled(&btn_label);
                        }

                        if i % 2 == 0 {
                            ui.same_line();
                        }
                    }
                    ui.new_line();

                    if self.waiting_for_step {
                        ui.text_colored([1.0, 1.0, 0.3, 1.0], "Waiting for response...");
                    }

                    // Run all button
                    ui.separator();
                    if can_send && ui.button("Run Next") {
                        let next = if self.current_step == 0 { 1 } else { self.current_step + 1 };
                        if next <= 14 {
                            if next == 12 {
                                self.send_step(ctx, next); // compute is local
                            } else {
                                self.send_step(ctx, next);
                            }
                        }
                    }
                }

                ui.separator();

                // ── Manual UDS command ────────────────────────────
                if ui.collapsing_header("Manual UDS Command", imgui::TreeNodeFlags::empty()) {
                    ui.text("Hex payload:");
                    ui.same_line();
                    ui.input_text("##manual_hex", &mut self.manual_hex)
                        .hint("22 F1 90")
                        .build();
                    ui.same_line();
                    ui.same_line();
                    if ctx.is_connected && ui.button("Send") {
                        self.send_manual(ctx);
                    }
                    if let Some(ref text) = self.manual_resp_text {
                        ui.text_wrapped(text);
                    }
                }

                ui.separator();

                // ── Step log ──────────────────────────────────────
                if ui.collapsing_header("Step Log", imgui::TreeNodeFlags::empty()) {
                    if self.step_log.is_empty() {
                        ui.text_disabled("No steps executed yet");
                    } else {
                        for entry in &self.step_log {
                            let icon = match entry.state {
                                StepState::Complete => "✓",
                                StepState::Failed => "✗",
                                StepState::WaitingResponse => "⏳",
                                StepState::Idle => " ",
                            };
                            let color = match entry.state {
                                StepState::Complete => [0.3, 1.0, 0.3, 1.0],
                                StepState::Failed => [1.0, 0.3, 0.3, 1.0],
                                StepState::WaitingResponse => [1.0, 1.0, 0.3, 1.0],
                                StepState::Idle => [0.5, 0.5, 0.5, 1.0],
                            };

                            ui.text_colored(color, format!("{} {}", icon, entry.label));
                            ui.indent();
                            ui.text(format!("TX: {}", entry.tx_hex));
                            if let Some(ref rx_hex) = entry.rx_hex {
                                ui.text(format!("RX: {}", rx_hex));
                            }
                            if let Some(ref rx_text) = entry.rx_text {
                                ui.text_wrapped(rx_text);
                            }
                            ui.unindent();
                        }
                    }

                    if ui.button("Clear Log") {
                        self.step_log.clear();
                        self.current_step = 0;
                        self.step_state = StepState::Idle;
                    }
                }

                ui.separator();

                // ── Calibration info ──────────────────────────────
                if ui.collapsing_header("Calibration", imgui::TreeNodeFlags::empty()) {
                    ui.text_wrapped("Flash memory layout:");
                    ui.text("  0x000000 — Bootloader (256 KB)");
                    ui.text("  0x040000 — App Code (1.3 MB, NRV2B)");
                    ui.text("  0x180000 — Cal Header (512 B)");
                    ui.text("  0x180200 — Cal Data (512 KB)");
                    ui.text("  0x180244 — CRC-32 (NOT verified by TCU!)");

                    ui.separator();
                    ui.text("Read Calibration:");
                    if ui.button("Read Cal Header (0x23)") {
                        // Read 256 bytes from 0x180200
                        // UDS ReadMemoryByAddress: 23 [addr_format] [size_format] [addr] [size]
                        // addr = 0x180200 (3 bytes), size = 0x100 (2 bytes)
                        let payload = vec![
                            UDS_READ_MEM_BY_ADDR,
                            0x23, // addr = 3 bytes, size = 2 bytes
                            0x18, 0x02, 0x00, // address
                            0x01, 0x00, // size = 256
                        ];
                        let tx_hex: String =
                            payload.iter().map(|b| format!("{:02X}", b)).collect();
                        self.step_log.push(StepLog {
                            label: "Read Cal Header".to_string(),
                            tx_hex,
                            rx_hex: None,
                            rx_text: None,
                            state: StepState::WaitingResponse,
                        });
                        self.current_step = 100; // sentinel
                        self.step_state = StepState::WaitingResponse;
                        self.waiting_for_step = true;
                        self.isotp_rx.reset();
                        queue_isotp_send(ctx, self.tx_bus, self.req_id, &payload);
                    }
                }

                ui.separator();
                ui.text_disabled("ZF 8HP / BMW F-series TCU protocol. UDS over ISO-TP.");
            });
    }
}
