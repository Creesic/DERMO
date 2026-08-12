use crate::core::{FrChannel, FrMessage};
use crate::hardware::flexray_interface::{
    FlexRayConfig, FlexRayInterface, FlexRayStatus, FrResult, InterfaceInfo, InterfaceType,
};
use crate::hardware::flextera_protocol::FlexteraStreamParser;
use async_trait::async_trait;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::io::AsyncReadExt;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio_serial::SerialPortBuilderExt;
use tracing::{error, info};

const RX_BUFFER_SIZE: usize = 10_000;

/// Passive USB-UART reader for the current FlexTeraRay capture application.
///
/// There is intentionally no serial write path in this backend. Even if a UI
/// or MCP caller invokes `send`, the request fails before bytes reach the port.
pub struct SerialFlexteraInterface {
    name: String,
    status: FlexRayStatus,
    config: Option<FlexRayConfig>,
    rx_buffer: Arc<Mutex<VecDeque<FrMessage>>>,
    records_received: Arc<AtomicU64>,
    diagnostics_received: Arc<AtomicU64>,
    reader_task: Option<JoinHandle<()>>,
    bus_id: u8,
}

impl SerialFlexteraInterface {
    pub fn new(port_name: &str) -> Self {
        Self::new_with_bus(port_name, 0)
    }

    pub fn new_with_bus(port_name: &str, bus_id: u8) -> Self {
        Self {
            name: port_name.to_string(),
            status: FlexRayStatus::Disconnected,
            config: None,
            rx_buffer: Arc::new(Mutex::new(VecDeque::with_capacity(RX_BUFFER_SIZE))),
            records_received: Arc::new(AtomicU64::new(0)),
            diagnostics_received: Arc::new(AtomicU64::new(0)),
            reader_task: None,
            bus_id,
        }
    }

    pub fn list_serial_ports() -> Vec<String> {
        tokio_serial::available_ports()
            .unwrap_or_default()
            .into_iter()
            .map(|port| port.port_name)
            .collect()
    }

    pub fn list_interface_info() -> Vec<InterfaceInfo> {
        Self::list_serial_ports()
            .into_iter()
            .map(|name| InterfaceInfo {
                description: Some(format!("FlexTeraRay passive capture ({name})")),
                name,
                interface_type: InterfaceType::Serial,
                available: true,
            })
            .collect()
    }

    pub fn records_received(&self) -> u64 {
        self.records_received.load(Ordering::Relaxed)
    }

    pub fn diagnostics_received(&self) -> u64 {
        self.diagnostics_received.load(Ordering::Relaxed)
    }
}

#[async_trait]
impl FlexRayInterface for SerialFlexteraInterface {
    fn name(&self) -> &str {
        &self.name
    }

    fn status(&self) -> FlexRayStatus {
        self.status
    }

    async fn connect(&mut self, config: FlexRayConfig) -> FrResult<()> {
        self.disconnect().await?;
        self.status = FlexRayStatus::Connecting;

        let port_name = self.name.clone();
        let baud_rate = config.baud_rate;
        let bus_id = self.bus_id;
        let rx_buffer = Arc::clone(&self.rx_buffer);
        self.records_received.store(0, Ordering::Relaxed);
        self.diagnostics_received.store(0, Ordering::Relaxed);
        let records_received = Arc::clone(&self.records_received);
        let diagnostics_received = Arc::clone(&self.diagnostics_received);
        let mut port = tokio_serial::new(&port_name, baud_rate)
            .open_native_async()
            .map_err(|error| format!("Open {port_name}: {error}"))?;

        info!(
            "FlexTeraRay passive capture connected on {} at {} baud",
            port_name, baud_rate
        );

        self.config = Some(config);
        self.reader_task = Some(tokio::spawn(async move {
            let mut parser = FlexteraStreamParser::new();
            let mut read_buffer = [0u8; 1024];

            loop {
                match port.read(&mut read_buffer).await {
                    Ok(0) => tokio::time::sleep(tokio::time::Duration::from_millis(1)).await,
                    Ok(count) => {
                        for record in parser.push(&read_buffer[..count]) {
                            records_received.fetch_add(1, Ordering::Relaxed);
                            if !record.is_bus_frame() {
                                if record.is_diagnostic() {
                                    diagnostics_received.fetch_add(1, Ordering::Relaxed);
                                }
                                continue;
                            }

                            let message = FrMessage::from_flexray_capture(
                                bus_id,
                                FrChannel::from_wire(record.channel),
                                record.slot_id,
                                record.cycle,
                                record.payload_length_words,
                                record.payload_words(),
                                record.header_crc,
                                record.header_flags,
                                record.slot_status,
                            );
                            let mut buffer = rx_buffer.lock().await;
                            if buffer.len() >= RX_BUFFER_SIZE {
                                buffer.pop_front();
                            }
                            buffer.push_back(message);
                        }
                    }
                    Err(error) => {
                        error!("FlexTeraRay receive failed: {}", error);
                        break;
                    }
                }
            }
        }));

        self.status = FlexRayStatus::Connected;
        Ok(())
    }

    async fn disconnect(&mut self) -> FrResult<()> {
        if let Some(task) = self.reader_task.take() {
            task.abort();
            let _ = task.await;
        }
        self.config = None;
        self.status = FlexRayStatus::Disconnected;
        Ok(())
    }

    async fn send(&mut self, _message: &FrMessage) -> FrResult<()> {
        Err("FlexTeraRay live hardware is receive-only; serial transmission is disabled".into())
    }

    async fn receive(&mut self) -> FrResult<Option<FrMessage>> {
        Ok(self.rx_buffer.lock().await.pop_front())
    }

    fn rx_buffer_size(&self) -> usize {
        self.rx_buffer
            .try_lock()
            .map(|buffer| buffer.len())
            .unwrap_or(0)
    }

    fn clear_rx_buffer(&mut self) {
        if let Ok(mut buffer) = self.rx_buffer.try_lock() {
            buffer.clear();
        }
    }

    fn list_interfaces() -> Vec<String> {
        Self::list_serial_ports()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{FrChannel, FrPayload};

    #[tokio::test]
    async fn physical_send_is_rejected_before_a_port_is_opened() {
        let mut interface = SerialFlexteraInterface::new("not-a-real-port");
        let message = FrMessage::new(0, FrChannel::A, 61, FrPayload::from_slice(&[0; 8]));

        let error = interface.send(&message).await.unwrap_err().to_string();
        assert!(error.contains("receive-only"));
    }
}
